use std::{fs, path::Path};

use rusqlite::{params_from_iter, types::Value, OptionalExtension};
use serde::{Deserialize, Serialize};

use super::{
    escape_like, make_search_snippet, read_body_file, split_http_message, Database, HistoryFilter,
    HistoryHeaderFilter, HistorySubstringFilter,
};
use crate::{
    error::{Result, WitnessError},
    history::HistoryEntry,
};

const HISTORY_PAGE_CAP: usize = 5_000;
const HISTORY_BODY_SCAN_CAP: usize = 5_000;
const HISTORY_GROUP_CAP: usize = 20;
const HISTORY_ENDPOINT_CAP: usize = 500;
const HISTORY_NEIGHBOR_CAP: usize = 50;
const HISTORY_ID_CAP: usize = 500;
const HISTORY_EXPORT_CAP: usize = 500;
const HISTORY_TEXT_CAP: usize = 1_048_576;
const PATH_WITHOUT_QUERY: &str = "CASE WHEN instr(q.path, '?') > 0 THEN substr(q.path, 1, instr(q.path, '?') - 1) ELSE q.path END";
const HISTORY_FROM: &str = " FROM requests q JOIN responses p ON p.request_id = q.id WHERE 1=1";
const HISTORY_COLUMNS: &str = "q.rowid, q.id, q.url, q.method, q.host, q.path, p.status, p.size, p.mime_type, p.duration_ms, q.timestamp, q.scoped";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HistoryPage {
    pub entries: Vec<HistoryEntry>,
    pub total: u64,
    pub truncated: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HistoryCount {
    pub key: String,
    pub count: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HistorySummary {
    pub total: u64,
    pub truncated: bool,
    pub by_host: Vec<HistoryCount>,
    pub by_method: Vec<HistoryCount>,
    pub by_status: Vec<HistoryCount>,
    pub by_mime_type: Vec<HistoryCount>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HistoryEndpoint {
    pub method: String,
    pub host: String,
    pub path: String,
    pub count: u64,
    pub sample_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HistoryEndpointPage {
    pub endpoints: Vec<HistoryEndpoint>,
    pub total: u64,
    pub truncated: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HistoryNeighbors {
    pub entry: HistoryEntry,
    pub before: Vec<HistoryEntry>,
    pub after: Vec<HistoryEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HistoryDeleteResult {
    pub deleted: Vec<String>,
    pub missing: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HistoryExportResult {
    pub path: String,
    pub format: String,
    pub count: u64,
    pub truncated: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Surface {
    Url,
    Path,
    Host,
    RequestHeaders,
    ResponseHeaders,
    RequestBody,
    ResponseBody,
}

impl Surface {
    fn is_body(self) -> bool {
        matches!(self, Self::RequestBody | Self::ResponseBody)
    }
}

struct HistoryPlan {
    where_sql: String,
    values: Vec<Value>,
    needle: Option<String>,
    surfaces: Vec<Surface>,
    order_sql: String,
    header: Option<HeaderPredicate>,
    substring: Option<SubstringPredicate>,
}

impl HistoryPlan {
    fn compile(filter: &HistoryFilter) -> Result<Self> {
        let mut sql = String::new();
        let mut values = Vec::new();
        push_methods(&mut sql, &mut values, filter)?;
        push_host(&mut sql, &mut values, filter)?;
        if let Some(path) = text_filter(filter.path.as_deref())? {
            sql.push_str(" AND q.path LIKE ? ESCAPE '\\'");
            values.push(like_contains(&path).into());
        }
        if let Some(prefix) = text_filter(filter.path_prefix.as_deref())? {
            sql.push_str(" AND q.path LIKE ? ESCAPE '\\'");
            values.push(like_prefix(&prefix).into());
        }
        if let Some(path) = text_filter(filter.path_exact.as_deref())? {
            sql.push_str(" AND ");
            sql.push_str(PATH_WITHOUT_QUERY);
            sql.push_str(" = ?");
            values.push(path.into());
        }
        push_extensions(&mut sql, &mut values, &filter.extensions, false)?;
        push_extensions(&mut sql, &mut values, &filter.exclude_extensions, true)?;
        if let Some(status) = filter.status_min {
            sql.push_str(" AND p.status >= ?");
            values.push(i64::from(status).into());
        }
        if let Some(status) = filter.status_max {
            sql.push_str(" AND p.status <= ?");
            values.push(i64::from(status).into());
        }
        if !filter.statuses.is_empty() {
            if filter.statuses.len() > 32 {
                return Err(invalid("statuses accepts at most 32 codes"));
            }
            sql.push_str(" AND p.status IN (");
            for (index, status) in filter.statuses.iter().enumerate() {
                if index > 0 {
                    sql.push(',');
                }
                sql.push('?');
                values.push(i64::from(*status).into());
            }
            sql.push(')');
        }
        if let Some(mime) = text_filter(filter.mime_type.as_deref())? {
            sql.push_str(" AND p.mime_type LIKE ? ESCAPE '\\'");
            values.push(like_contains(&mime).into());
        }
        push_range(
            &mut sql,
            &mut values,
            "p.size",
            filter.min_length,
            filter.max_length,
        )?;
        push_range(
            &mut sql,
            &mut values,
            "p.duration_ms",
            filter.min_duration,
            filter.max_duration,
        )?;
        if let Some(since) = filter
            .since
            .as_deref()
            .filter(|value| !value.trim().is_empty())
        {
            sql.push_str(" AND q.timestamp >= ?");
            values.push(normalize_timestamp(since, false)?.into());
        }
        if let Some(until) = filter
            .until
            .as_deref()
            .filter(|value| !value.trim().is_empty())
        {
            sql.push_str(" AND q.timestamp <= ?");
            values.push(normalize_timestamp(until, true)?.into());
        }
        if filter.in_scope_only {
            sql.push_str(" AND q.scoped = 1");
        }
        push_slices(&mut sql, &mut values, filter)?;
        let header = header_predicate(filter)?;
        let substring = substring_predicate(filter)?;
        if let Some(header) = header.as_ref() {
            push_header_prefilter(&mut sql, &mut values, header);
        }

        let needle = text_filter(filter.search.as_deref())?;
        let surfaces = surfaces_for(filter, needle.is_some())?;
        let mut where_sql = sql;
        if let Some(needle) = needle.as_deref() {
            if !surfaces.iter().any(|surface| surface.is_body()) {
                push_text_search(&mut where_sql, &mut values, needle, &surfaces);
            }
        }
        Ok(Self {
            where_sql,
            values,
            needle,
            surfaces,
            order_sql: order_clause(filter),
            header,
            substring,
        })
    }

    fn scans_bodies(&self) -> bool {
        self.needle.is_some() && self.surfaces.iter().any(|surface| surface.is_body())
    }

    fn scans_messages(&self) -> bool {
        self.scans_bodies() || self.header.is_some() || self.substring.is_some()
    }
}

impl Database {
    pub fn query_history_page(
        &self,
        filter: &HistoryFilter,
        offset: usize,
        limit: usize,
    ) -> Result<HistoryPage> {
        let plan = HistoryPlan::compile(filter)?;
        let limit = limit.min(HISTORY_PAGE_CAP);
        if plan.scans_messages() {
            let (entries, truncated) = self.scan_matches(&plan)?;
            let total = entries.len() as u64;
            let entries = entries.into_iter().skip(offset).take(limit).collect();
            return Ok(HistoryPage {
                entries,
                total,
                truncated,
            });
        }
        let total = self.count_where(&plan.where_sql, &plan.values)?;
        let mut entries = self.page_where(&plan, offset, limit)?;
        if let Some(needle) = plan.needle.as_deref() {
            for entry in &mut entries {
                entry.match_snippet = self.snippet_for(entry, needle)?;
            }
        }
        Ok(HistoryPage {
            entries,
            total,
            truncated: false,
        })
    }

    pub fn summarize_history(&self, filter: &HistoryFilter) -> Result<HistorySummary> {
        let plan = HistoryPlan::compile(filter)?;
        if plan.scans_messages() {
            let (entries, truncated) = self.scan_matches(&plan)?;
            return Ok(HistorySummary {
                total: entries.len() as u64,
                truncated,
                by_host: counts(&entries, |entry| entry.host.clone()),
                by_method: counts(&entries, |entry| entry.method.clone()),
                by_status: counts(&entries, |entry| entry.status.to_string()),
                by_mime_type: counts(&entries, |entry| entry.mime_type.clone()),
            });
        }
        Ok(HistorySummary {
            total: self.count_where(&plan.where_sql, &plan.values)?,
            truncated: false,
            by_host: self.grouped(&plan, "q.host")?,
            by_method: self.grouped(&plan, "q.method")?,
            by_status: self.grouped(&plan, "CAST(p.status AS TEXT)")?,
            by_mime_type: self.grouped(&plan, "p.mime_type")?,
        })
    }

    pub fn list_history_endpoints(
        &self,
        filter: &HistoryFilter,
        limit: usize,
    ) -> Result<HistoryEndpointPage> {
        let plan = HistoryPlan::compile(filter)?;
        let limit = limit.clamp(1, HISTORY_ENDPOINT_CAP);
        if plan.scans_messages() {
            let (entries, truncated) = self.scan_matches(&plan)?;
            return Ok(HistoryEndpointPage {
                total: entries.len() as u64,
                truncated,
                endpoints: endpoints_from(&entries, limit),
            });
        }
        let sql = format!(
            "SELECT q.method, q.host, {PATH_WITHOUT_QUERY}, COUNT(*), MIN(q.id){HISTORY_FROM}{} GROUP BY q.method, q.host, {PATH_WITHOUT_QUERY} ORDER BY COUNT(*) DESC, q.host, {PATH_WITHOUT_QUERY} LIMIT ?",
            plan.where_sql
        );
        let mut values = plan.values.clone();
        values.push((limit as i64).into());
        let mut statement = self.connection.prepare_cached(&sql)?;
        let rows = statement.query_map(params_from_iter(values), |row| {
            Ok(HistoryEndpoint {
                method: row.get(0)?,
                host: row.get(1)?,
                path: row.get(2)?,
                count: row.get::<_, i64>(3)? as u64,
                sample_id: row.get(4)?,
            })
        })?;
        Ok(HistoryEndpointPage {
            endpoints: rows.collect::<std::result::Result<Vec<_>, _>>()?,
            total: self.count_where(&plan.where_sql, &plan.values)?,
            truncated: false,
        })
    }

    pub fn history_neighbors(
        &self,
        id: &str,
        before: usize,
        after: usize,
        same_host: bool,
    ) -> Result<Option<HistoryNeighbors>> {
        let before = before.min(HISTORY_NEIGHBOR_CAP);
        let after = after.min(HISTORY_NEIGHBOR_CAP);
        let anchor = self.entry_by_id(id)?;
        let Some(anchor) = anchor else {
            return Ok(None);
        };
        let host_sql = if same_host { " AND q.host = ?" } else { "" };
        let mut before_values: Vec<Value> = vec![
            anchor.timestamp.clone().into(),
            anchor.timestamp.clone().into(),
            (anchor.sequence as i64).into(),
        ];
        if same_host {
            before_values.push(anchor.host.clone().into());
        }
        before_values.push((before as i64).into());
        let before_sql = format!(
            "SELECT {HISTORY_COLUMNS}{HISTORY_FROM} AND (q.timestamp < ? OR (q.timestamp = ? AND q.rowid < ?)){host_sql} ORDER BY q.timestamp DESC, q.rowid DESC LIMIT ?"
        );
        let mut before_entries = self.entries(&before_sql, before_values)?;
        before_entries.reverse();
        let mut after_values: Vec<Value> = vec![
            anchor.timestamp.clone().into(),
            anchor.timestamp.clone().into(),
            (anchor.sequence as i64).into(),
        ];
        if same_host {
            after_values.push(anchor.host.clone().into());
        }
        after_values.push((after as i64).into());
        let after_sql = format!(
            "SELECT {HISTORY_COLUMNS}{HISTORY_FROM} AND (q.timestamp > ? OR (q.timestamp = ? AND q.rowid > ?)){host_sql} ORDER BY q.timestamp ASC, q.rowid ASC LIMIT ?"
        );
        Ok(Some(HistoryNeighbors {
            entry: anchor,
            before: before_entries,
            after: self.entries(&after_sql, after_values)?,
        }))
    }

    pub fn delete_exchanges(&mut self, ids: &[String]) -> Result<HistoryDeleteResult> {
        if ids.len() > HISTORY_ID_CAP {
            return Err(invalid("delete at most 500 history entries at once"));
        }
        let transaction = self.connection.transaction()?;
        let mut deleted = Vec::new();
        let mut missing = Vec::new();
        let mut paths = Vec::new();
        for id in ids {
            let found: Option<(String, Option<String>)> = transaction
                .query_row(
                    "SELECT q.body_path, p.body_path FROM requests q LEFT JOIN responses p ON p.request_id = q.id WHERE q.id = ?1",
                    [id],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .optional()?;
            let Some((request_path, response_path)) = found else {
                missing.push(id.clone());
                continue;
            };
            let count = transaction.execute("DELETE FROM requests WHERE id = ?1", [id])?;
            if count == 0 {
                missing.push(id.clone());
                continue;
            }
            deleted.push(id.clone());
            paths.push(request_path);
            if let Some(path) = response_path {
                paths.push(path);
            }
        }
        transaction.commit()?;
        for path in paths {
            let _ = fs::remove_file(path);
        }
        Ok(HistoryDeleteResult { deleted, missing })
    }

    pub fn export_history(
        &self,
        filter: &HistoryFilter,
        ids: &[String],
        format: &str,
        path: &Path,
        limit: usize,
    ) -> Result<HistoryExportResult> {
        let format = match format {
            "har" | "raw" | "curl" => format,
            _ => return Err(invalid("format must be har, raw, or curl")),
        };
        if path.as_os_str().is_empty() || !path.is_absolute() {
            return Err(invalid("export path must be absolute"));
        }
        if path.file_name().and_then(|name| name.to_str()) == Some("witness.sqlite3") {
            return Err(invalid("refusing to overwrite the project database"));
        }
        let limit = limit.clamp(1, HISTORY_EXPORT_CAP);
        let (details, truncated) = if ids.is_empty() {
            let page = self.query_history_page(filter, 0, limit)?;
            let truncated = page.truncated || page.total > page.entries.len() as u64;
            let mut details = Vec::with_capacity(page.entries.len());
            for entry in page.entries {
                let Some(detail) = self.get_detail(&entry.id)? else {
                    continue;
                };
                details.push(detail);
            }
            (details, truncated)
        } else {
            if ids.len() > HISTORY_ID_CAP {
                return Err(invalid("export at most 500 history ids at once"));
            }
            let mut details = Vec::new();
            for id in ids.iter().take(limit) {
                let Some(detail) = self.get_detail(id)? else {
                    return Err(invalid(format!("history entry was not found: {id}")));
                };
                details.push(detail);
            }
            (details, ids.len() > limit)
        };
        let count = details.len() as u64;
        match format {
            "har" => {
                write_new_file(path, &serde_json::to_vec_pretty(&har_document(&details))?)?;
            }
            "curl" => {
                let mut script = String::from("#!/bin/sh\n");
                for detail in &details {
                    script.push_str(&format!(
                        "\n# {} {} {}\n{}\n",
                        detail.entry.id,
                        detail.entry.method,
                        detail.entry.url,
                        curl_command(&detail.entry.url, &detail.request)
                    ));
                }
                write_new_file(path, script.as_bytes())?;
            }
            "raw" => {
                fs::create_dir(path)?;
                let mut index = Vec::new();
                for detail in &details {
                    let stem = format!(
                        "{:06}-{}-{}",
                        detail.entry.sequence,
                        safe_token(&detail.entry.method),
                        detail.entry.id
                    );
                    fs::write(path.join(format!("{stem}.req")), &detail.request)?;
                    fs::write(path.join(format!("{stem}.res")), &detail.response)?;
                    index.push(serde_json::json!({
                        "id": detail.entry.id,
                        "sequence": detail.entry.sequence,
                        "method": detail.entry.method,
                        "url": detail.entry.url,
                        "status": detail.entry.status,
                        "request": format!("{stem}.req"),
                        "response": format!("{stem}.res"),
                    }));
                }
                fs::write(path.join("index.json"), serde_json::to_vec_pretty(&index)?)?;
            }
            _ => unreachable!(),
        }
        Ok(HistoryExportResult {
            path: path.display().to_string(),
            format: format.to_string(),
            count,
            truncated,
        })
    }

    fn scan_matches(&self, plan: &HistoryPlan) -> Result<(Vec<HistoryEntry>, bool)> {
        let sql = format!(
            "SELECT {HISTORY_COLUMNS}, q.headers, p.headers, q.body_path, p.body_path{HISTORY_FROM}{}{} LIMIT ?",
            plan.where_sql, plan.order_sql
        );
        let mut values = plan.values.clone();
        values.push((HISTORY_BODY_SCAN_CAP as i64).into());
        let mut statement = self.connection.prepare_cached(&sql)?;
        let rows = statement.query_map(params_from_iter(values), |row| {
            Ok(Candidate {
                entry: map_row(row)?,
                request_headers: row.get(12)?,
                response_headers: row.get(13)?,
                request_body_path: row.get(14)?,
                response_body_path: row.get(15)?,
            })
        })?;
        let candidates = rows.collect::<std::result::Result<Vec<_>, _>>()?;
        let truncated = candidates.len() == HISTORY_BODY_SCAN_CAP;
        let mut matches = Vec::new();
        for mut candidate in candidates {
            if let Some(needle) = plan.needle.as_deref().filter(|_| plan.scans_bodies()) {
                let Some(snippet) = match_candidate(&mut candidate, needle, &plan.surfaces)? else {
                    continue;
                };
                candidate.entry.match_snippet = Some(snippet);
            }
            if let Some(header) = plan.header.as_ref() {
                if !header_predicate_matches(&candidate, header) {
                    continue;
                }
            }
            if let Some(substring) = plan.substring.as_ref() {
                if !substring_predicate_matches(&candidate, substring)? {
                    continue;
                }
            }
            matches.push(candidate.entry);
        }
        self.attach_slice_tags(&mut matches)?;
        Ok((matches, truncated))
    }

    fn count_where(&self, where_sql: &str, values: &[Value]) -> Result<u64> {
        let sql = format!("SELECT COUNT(*){HISTORY_FROM}{where_sql}");
        let total: i64 =
            self.connection
                .query_row(&sql, params_from_iter(values.iter()), |row| row.get(0))?;
        Ok(total as u64)
    }

    fn page_where(
        &self,
        plan: &HistoryPlan,
        offset: usize,
        limit: usize,
    ) -> Result<Vec<HistoryEntry>> {
        let sql = format!(
            "SELECT {HISTORY_COLUMNS}{HISTORY_FROM}{}{} LIMIT ? OFFSET ?",
            plan.where_sql, plan.order_sql
        );
        let mut values = plan.values.clone();
        values.push((limit as i64).into());
        values.push((offset as i64).into());
        self.entries(&sql, values)
    }

    fn grouped(&self, plan: &HistoryPlan, expression: &str) -> Result<Vec<HistoryCount>> {
        let sql = format!(
            "SELECT {expression}, COUNT(*){HISTORY_FROM}{} GROUP BY {expression} ORDER BY COUNT(*) DESC, {expression} LIMIT {HISTORY_GROUP_CAP}",
            plan.where_sql
        );
        let mut statement = self.connection.prepare_cached(&sql)?;
        let rows = statement.query_map(params_from_iter(plan.values.iter()), |row| {
            Ok(HistoryCount {
                key: row.get::<_, Option<String>>(0)?.unwrap_or_default(),
                count: row.get::<_, i64>(1)? as u64,
            })
        })?;
        Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
    }

    fn entries(&self, sql: &str, values: Vec<Value>) -> Result<Vec<HistoryEntry>> {
        let mut statement = self.connection.prepare_cached(sql)?;
        let rows = statement.query_map(params_from_iter(values), map_row)?;
        let mut entries = rows.collect::<std::result::Result<Vec<_>, _>>()?;
        self.attach_slice_tags(&mut entries)?;
        Ok(entries)
    }

    fn entry_by_id(&self, id: &str) -> Result<Option<HistoryEntry>> {
        let sql = format!("SELECT {HISTORY_COLUMNS}{HISTORY_FROM} AND q.id = ?");
        let entry = self.connection.query_row(&sql, [id], map_row).optional()?;
        let Some(mut entry) = entry else {
            return Ok(None);
        };
        self.attach_slice_tags(std::slice::from_mut(&mut entry))?;
        Ok(Some(entry))
    }

    fn snippet_for(&self, entry: &HistoryEntry, needle: &str) -> Result<Option<String>> {
        let metadata = format!(
            "{} {} {} {} {}",
            entry.method, entry.url, entry.host, entry.status, entry.mime_type
        );
        let Some(detail) = self.get_detail(&entry.id)? else {
            return Ok(make_search_snippet(&metadata, needle));
        };
        let searchable = format!(
            "{metadata}\n{}\n{}",
            String::from_utf8_lossy(&detail.request),
            String::from_utf8_lossy(&detail.response)
        );
        Ok(make_search_snippet(&searchable, needle))
    }
}

struct Candidate {
    entry: HistoryEntry,
    request_headers: Vec<u8>,
    response_headers: Vec<u8>,
    request_body_path: String,
    response_body_path: String,
}

fn match_candidate(
    candidate: &mut Candidate,
    needle: &str,
    surfaces: &[Surface],
) -> Result<Option<String>> {
    for surface in surfaces {
        let haystack = match surface {
            Surface::Url => candidate.entry.url.as_bytes().to_vec(),
            Surface::Path => candidate.entry.path.as_bytes().to_vec(),
            Surface::Host => candidate.entry.host.as_bytes().to_vec(),
            Surface::RequestHeaders => candidate.request_headers.clone(),
            Surface::ResponseHeaders => candidate.response_headers.clone(),
            Surface::RequestBody => read_body_file(&candidate.request_body_path)?,
            Surface::ResponseBody => read_body_file(&candidate.response_body_path)?,
        };
        if let Some(index) = find_ascii_ci(&haystack, needle) {
            return Ok(Some(snippet_at(&haystack, index, needle.len())));
        }
    }
    Ok(None)
}

fn map_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<HistoryEntry> {
    Ok(HistoryEntry {
        sequence: row.get::<_, i64>(0)? as u64,
        id: row.get(1)?,
        url: row.get(2)?,
        method: row.get(3)?,
        host: row.get(4)?,
        path: row.get(5)?,
        status: row.get(6)?,
        length: row.get::<_, i64>(7)? as usize,
        mime_type: row.get(8)?,
        duration_ms: row.get::<_, i64>(9)? as u64,
        timestamp: row.get(10)?,
        scoped: row.get(11)?,
        tags: Vec::new(),
        match_snippet: None,
    })
}

fn push_methods(sql: &mut String, values: &mut Vec<Value>, filter: &HistoryFilter) -> Result<()> {
    let methods: Vec<String> = if !filter.methods.is_empty() {
        filter
            .methods
            .iter()
            .map(|method| method.trim().to_ascii_uppercase())
            .filter(|method| !method.is_empty())
            .collect()
    } else if let Some(method) = filter
        .method
        .as_deref()
        .map(str::trim)
        .filter(|method| !method.is_empty())
    {
        vec![method.to_ascii_uppercase()]
    } else {
        Vec::new()
    };
    if methods.is_empty() {
        return Ok(());
    }
    if methods.len() > 32 {
        return Err(invalid("methods accepts at most 32 values"));
    }
    sql.push_str(" AND upper(q.method) IN (");
    for (index, method) in methods.iter().enumerate() {
        if index > 0 {
            sql.push(',');
        }
        sql.push('?');
        values.push(method.clone().into());
    }
    sql.push(')');
    Ok(())
}

fn push_extensions(
    sql: &mut String,
    values: &mut Vec<Value>,
    extensions: &[String],
    exclude: bool,
) -> Result<()> {
    let extensions = normalize_extensions(extensions)?;
    if extensions.is_empty() {
        return Ok(());
    }
    sql.push_str(if exclude { " AND NOT (" } else { " AND (" });
    for (index, extension) in extensions.iter().enumerate() {
        if index > 0 {
            sql.push_str(" OR ");
        }
        sql.push_str(PATH_WITHOUT_QUERY);
        sql.push_str(" LIKE ? ESCAPE '\\'");
        values.push(format!("%.{extension}").into());
    }
    sql.push(')');
    Ok(())
}

fn push_range(
    sql: &mut String,
    values: &mut Vec<Value>,
    column: &str,
    min: Option<i64>,
    max: Option<i64>,
) -> Result<()> {
    if let Some(min) = min {
        if min < 0 {
            return Err(invalid(format!("{column} minimum cannot be negative")));
        }
        sql.push_str(" AND ");
        sql.push_str(column);
        sql.push_str(" >= ?");
        values.push(min.into());
    }
    if let Some(max) = max {
        if max < 0 {
            return Err(invalid(format!("{column} maximum cannot be negative")));
        }
        sql.push_str(" AND ");
        sql.push_str(column);
        sql.push_str(" <= ?");
        values.push(max.into());
    }
    Ok(())
}

fn push_text_search(sql: &mut String, values: &mut Vec<Value>, needle: &str, surfaces: &[Surface]) {
    let mut columns = Vec::new();
    for surface in surfaces {
        match surface {
            Surface::Url => columns.push("q.url"),
            Surface::Path => columns.push("q.path"),
            Surface::Host => columns.push("q.host"),
            Surface::RequestHeaders => columns.push("CAST(q.headers AS TEXT)"),
            Surface::ResponseHeaders => columns.push("CAST(p.headers AS TEXT)"),
            Surface::RequestBody | Surface::ResponseBody => {}
        }
    }
    if columns.is_empty() {
        return;
    }
    sql.push_str(" AND (");
    for (index, column) in columns.iter().enumerate() {
        if index > 0 {
            sql.push_str(" OR ");
        }
        sql.push_str(column);
        sql.push_str(" LIKE ? ESCAPE '\\'");
        values.push(like_contains(needle).into());
    }
    sql.push(')');
}

fn surfaces_for(filter: &HistoryFilter, searching: bool) -> Result<Vec<Surface>> {
    if !searching && filter.search_in.is_empty() {
        return Ok(Vec::new());
    }
    if filter.search_in.is_empty() {
        return Ok(vec![
            Surface::Url,
            Surface::RequestHeaders,
            Surface::ResponseHeaders,
        ]);
    }
    if filter.search_in.len() > 7 {
        return Err(invalid("searchIn accepts at most 7 surfaces"));
    }
    let mut surfaces = Vec::new();
    for value in &filter.search_in {
        let surface = match value.as_str() {
            "url" => Surface::Url,
            "path" => Surface::Path,
            "host" => Surface::Host,
            "requestHeaders" => Surface::RequestHeaders,
            "responseHeaders" => Surface::ResponseHeaders,
            "requestBody" => Surface::RequestBody,
            "responseBody" => Surface::ResponseBody,
            _ => return Err(invalid("searchIn must contain url, path, host, requestHeaders, responseHeaders, requestBody, or responseBody")),
        };
        if !surfaces.contains(&surface) {
            surfaces.push(surface);
        }
    }
    Ok(surfaces)
}

fn order_clause(filter: &HistoryFilter) -> String {
    let column = match filter.sort_by.as_deref() {
        Some("method") => "q.method",
        Some("host") => "q.host",
        Some("path") => "q.path",
        Some("status") => "p.status",
        Some("length") => "p.size",
        Some("mimeType") => "p.mime_type",
        Some("durationMs") => "p.duration_ms",
        _ => "q.timestamp",
    };
    format!(
        " ORDER BY {column} {} , q.rowid {}",
        if filter.sort_descending {
            "DESC"
        } else {
            "ASC"
        },
        if filter.sort_descending {
            "DESC"
        } else {
            "ASC"
        }
    )
}

fn text_filter(value: Option<&str>) -> Result<Option<String>> {
    let Some(value) = value.map(str::trim).filter(|value| !value.is_empty()) else {
        return Ok(None);
    };
    if value.len() > 512 {
        return Err(invalid(
            "history text filters must be 512 characters or fewer",
        ));
    }
    Ok(Some(value.to_string()))
}

fn normalize_extensions(values: &[String]) -> Result<Vec<String>> {
    if values.len() > 32 {
        return Err(invalid("extension filters accept at most 32 values"));
    }
    let mut extensions = Vec::new();
    for value in values {
        let extension = value.trim().trim_start_matches('.').to_ascii_lowercase();
        if extension.is_empty() {
            continue;
        }
        if !extension.bytes().all(|byte| byte.is_ascii_alphanumeric()) || extension.len() > 16 {
            return Err(invalid(format!("'{value}' is not a file extension")));
        }
        if !extensions.contains(&extension) {
            extensions.push(extension);
        }
    }
    Ok(extensions)
}

fn normalize_timestamp(value: &str, end_of_day: bool) -> Result<String> {
    let value = value.trim();
    if value.len() > 64 {
        return Err(invalid(
            "history time filters must be ISO-8601 timestamps or YYYY-MM-DD dates",
        ));
    }
    let value = value
        .strip_suffix('Z')
        .map(|prefix| format!("{prefix}+00:00"))
        .unwrap_or_else(|| value.to_string());
    if value.len() == 10
        && value.as_bytes().get(4) == Some(&b'-')
        && value.as_bytes().get(7) == Some(&b'-')
    {
        return Ok(if end_of_day {
            format!("{value}T23:59:59.999999999+00:00")
        } else {
            format!("{value}T00:00:00+00:00")
        });
    }
    Ok(value)
}

fn push_host(sql: &mut String, values: &mut Vec<Value>, filter: &HistoryFilter) -> Result<()> {
    let mode = filter.host_mode.as_deref().unwrap_or("").trim();
    let host = text_filter(filter.host.as_deref())?;
    if !mode.is_empty() && host.is_none() {
        return Err(invalid("hostMode requires host"));
    }
    let Some(host) = host else {
        return Ok(());
    };
    if mode.is_empty() {
        if filter.exact_host {
            sql.push_str(" AND q.host = ? COLLATE NOCASE");
            values.push(host.into());
        } else {
            sql.push_str(" AND q.host LIKE ? ESCAPE '\\'");
            values.push(like_contains(&host).into());
        }
        return Ok(());
    }
    let pattern = host_pattern(&host)?;
    let apex = matches!(mode, "exact" | "domain");
    let children = matches!(mode, "domain" | "subdomain");
    if !apex && !children {
        return Err(invalid("hostMode must be exact, domain, or subdomain"));
    }
    let mut clauses: Vec<(String, String)> = Vec::new();
    if apex {
        clauses.push(("q.host = ? COLLATE NOCASE".into(), pattern.clone()));
        clauses.push((
            "q.host LIKE ? ESCAPE '\\'".into(),
            format!("{}:%", escape_like(&pattern)),
        ));
    }
    if children {
        clauses.push((
            "q.host LIKE ? ESCAPE '\\'".into(),
            format!("%.{}", escape_like(&pattern)),
        ));
        clauses.push((
            "q.host LIKE ? ESCAPE '\\'".into(),
            format!("%.{}:%", escape_like(&pattern)),
        ));
    }
    sql.push_str(" AND (");
    for (index, (clause, value)) in clauses.into_iter().enumerate() {
        if index > 0 {
            sql.push_str(" OR ");
        }
        sql.push_str(&clause);
        values.push(value.into());
    }
    sql.push(')');
    Ok(())
}

fn host_pattern(value: &str) -> Result<String> {
    let value = value.trim().trim_matches('.');
    let value = match value.rsplit_once(':') {
        Some((name, port))
            if !name.is_empty()
                && !name.contains(':')
                && !port.is_empty()
                && port.bytes().all(|byte| byte.is_ascii_digit()) =>
        {
            name
        }
        _ => value,
    };
    let host = value.trim_matches(['[', ']']).to_ascii_lowercase();
    if host.is_empty()
        || host.len() > 253
        || host.contains('*')
        || host.contains('/')
        || host.contains(' ')
    {
        return Err(invalid("hostMode needs a hostname"));
    }
    Ok(host)
}

fn push_slices(sql: &mut String, values: &mut Vec<Value>, filter: &HistoryFilter) -> Result<()> {
    let mut names = Vec::new();
    if let Some(name) = text_filter(filter.slice.as_deref())? {
        names.push(name);
    }
    for name in &filter.slices {
        if let Some(name) = text_filter(Some(name))? {
            if !names
                .iter()
                .any(|existing: &String| existing.eq_ignore_ascii_case(&name))
            {
                names.push(name);
            }
        }
    }
    if names.is_empty() {
        return Ok(());
    }
    if names.len() > 12 {
        return Err(invalid("slices accepts at most 12 names"));
    }
    let mode = match filter.slice_mode.as_deref().unwrap_or("").trim() {
        "" | "all" => "all",
        "any" => "any",
        _ => return Err(invalid("sliceMode must be all or any")),
    };
    const EXISTS: &str = "EXISTS (SELECT 1 FROM request_slice_tags t JOIN slices s ON s.id = t.slice_id WHERE t.request_id = q.id AND ";
    if mode == "any" {
        sql.push_str(" AND ");
        sql.push_str(EXISTS);
        sql.push('(');
        for (index, name) in names.iter().enumerate() {
            if index > 0 {
                sql.push_str(" OR ");
            }
            sql.push_str("s.name = ? COLLATE NOCASE");
            values.push(name.clone().into());
        }
        sql.push_str("))");
        return Ok(());
    }
    for name in names {
        sql.push_str(" AND ");
        sql.push_str(EXISTS);
        sql.push_str("s.name = ? COLLATE NOCASE)");
        values.push(name.into());
    }
    Ok(())
}

#[derive(Clone, Copy)]
enum MessageSide {
    Request,
    Response,
    Either,
}

struct HeaderPredicate {
    name: String,
    value: Option<String>,
    side: MessageSide,
}

struct SubstringPredicate {
    value: String,
    side: MessageSide,
}

fn header_predicate(filter: &HistoryFilter) -> Result<Option<HeaderPredicate>> {
    let Some(header) = filter.header.as_ref() else {
        return Ok(None);
    };
    if header.name.trim().is_empty()
        && header.value.as_deref().unwrap_or("").trim().is_empty()
        && header.side.trim().is_empty()
    {
        return Ok(None);
    }
    predicate_header(header)
}

fn predicate_header(header: &HistoryHeaderFilter) -> Result<Option<HeaderPredicate>> {
    let name = header.name.trim();
    if name.is_empty()
        || name.len() > 128
        || !name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
    {
        return Err(invalid("header.name must be a header name"));
    }
    let value = match header
        .value
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        Some(value)
            if value.chars().count() > 512
                || value
                    .bytes()
                    .any(|byte| matches!(byte, b'\0' | b'\r' | b'\n')) =>
        {
            return Err(invalid("header.value must be 512 characters or fewer"));
        }
        Some(value) => Some(value.to_owned()),
        None => None,
    };
    let side = match header.side.trim() {
        "" | "either" => MessageSide::Either,
        "request" => MessageSide::Request,
        "response" => MessageSide::Response,
        _ => return Err(invalid("header.side must be request, response, or either")),
    };
    Ok(Some(HeaderPredicate {
        name: name.to_owned(),
        value,
        side,
    }))
}

fn substring_predicate(filter: &HistoryFilter) -> Result<Option<SubstringPredicate>> {
    let Some(substring) = filter.substring.as_ref() else {
        return Ok(None);
    };
    if substring.value.is_empty() && substring.side.trim().is_empty() {
        return Ok(None);
    }
    predicate_substring(substring)
}

fn predicate_substring(substring: &HistorySubstringFilter) -> Result<Option<SubstringPredicate>> {
    if substring.value.is_empty() || substring.value.chars().count() > 512 {
        return Err(invalid("substring.value must be 1 to 512 characters"));
    }
    let side = match substring.side.trim() {
        "request" => MessageSide::Request,
        "response" => MessageSide::Response,
        _ => return Err(invalid("substring.side must be request or response")),
    };
    Ok(Some(SubstringPredicate {
        value: substring.value.clone(),
        side,
    }))
}

fn push_header_prefilter(sql: &mut String, values: &mut Vec<Value>, header: &HeaderPredicate) {
    let pattern = like_contains(&header.name);
    match header.side {
        MessageSide::Request => {
            sql.push_str(" AND q.headers LIKE ? ESCAPE '\\'");
            values.push(pattern.into());
        }
        MessageSide::Response => {
            sql.push_str(" AND p.headers LIKE ? ESCAPE '\\'");
            values.push(pattern.into());
        }
        MessageSide::Either => {
            sql.push_str(" AND (q.headers LIKE ? ESCAPE '\\' OR p.headers LIKE ? ESCAPE '\\')");
            values.push(pattern.clone().into());
            values.push(pattern.into());
        }
    }
}

fn header_predicate_matches(candidate: &Candidate, header: &HeaderPredicate) -> bool {
    match header.side {
        MessageSide::Request => header_blob_matches(
            &candidate.request_headers,
            &header.name,
            header.value.as_deref(),
        ),
        MessageSide::Response => header_blob_matches(
            &candidate.response_headers,
            &header.name,
            header.value.as_deref(),
        ),
        MessageSide::Either => {
            header_blob_matches(
                &candidate.request_headers,
                &header.name,
                header.value.as_deref(),
            ) || header_blob_matches(
                &candidate.response_headers,
                &header.name,
                header.value.as_deref(),
            )
        }
    }
}

fn header_blob_matches(blob: &[u8], name: &str, expected: Option<&str>) -> bool {
    String::from_utf8_lossy(blob).split('\n').any(|line| {
        let line = line.trim_end_matches('\r');
        let Some((raw_name, raw_value)) = line.split_once(':') else {
            return false;
        };
        if !raw_name.trim().eq_ignore_ascii_case(name) {
            return false;
        }
        match expected {
            None => true,
            Some(expected) => raw_value.trim().as_bytes() == expected.as_bytes(),
        }
    })
}

fn substring_predicate_matches(
    candidate: &Candidate,
    predicate: &SubstringPredicate,
) -> Result<bool> {
    let (headers, path) = match predicate.side {
        MessageSide::Request => (
            &candidate.request_headers,
            candidate.request_body_path.as_str(),
        ),
        MessageSide::Response => (
            &candidate.response_headers,
            candidate.response_body_path.as_str(),
        ),
        MessageSide::Either => return Ok(false),
    };
    let needle = predicate.value.as_bytes();
    if contains_literal(headers, needle) {
        return Ok(true);
    }
    let body = read_body_file(path)?;
    if contains_literal(&body, needle) {
        return Ok(true);
    }
    if needle.len() > 1 && !headers.is_empty() && !body.is_empty() {
        let start = headers.len().saturating_sub(needle.len() - 1);
        let mut bridge = headers[start..].to_vec();
        bridge.extend_from_slice(&body[..needle.len().saturating_sub(1).min(body.len())]);
        return Ok(contains_literal(&bridge, needle));
    }
    Ok(false)
}

fn contains_literal(haystack: &[u8], needle: &[u8]) -> bool {
    !needle.is_empty()
        && needle.len() <= haystack.len()
        && haystack
            .windows(needle.len())
            .any(|window| window == needle)
}

fn like_contains(value: &str) -> String {
    format!("%{}%", escape_like(value))
}

fn like_prefix(value: &str) -> String {
    format!("{}%", escape_like(value))
}

fn find_ascii_ci(haystack: &[u8], needle: &str) -> Option<usize> {
    let needle: Vec<u8> = needle
        .bytes()
        .map(|byte| byte.to_ascii_lowercase())
        .collect();
    if needle.is_empty() || haystack.len() < needle.len() {
        return None;
    }
    haystack.windows(needle.len()).position(|window| {
        window
            .iter()
            .zip(&needle)
            .all(|(byte, expected)| byte.to_ascii_lowercase() == *expected)
    })
}

fn snippet_at(haystack: &[u8], index: usize, len: usize) -> String {
    let start = index.saturating_sub(48);
    let end = (index + len + 72).min(haystack.len());
    String::from_utf8_lossy(&haystack[start..end])
        .chars()
        .map(|ch| if ch.is_control() { ' ' } else { ch })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn counts(entries: &[HistoryEntry], key: impl Fn(&HistoryEntry) -> String) -> Vec<HistoryCount> {
    let mut grouped: Vec<HistoryCount> = Vec::new();
    for entry in entries {
        let value = key(entry);
        if let Some(existing) = grouped.iter_mut().find(|item| item.key == value) {
            existing.count += 1;
        } else {
            grouped.push(HistoryCount {
                key: value,
                count: 1,
            });
        }
    }
    grouped.sort_by(|left, right| {
        right
            .count
            .cmp(&left.count)
            .then_with(|| left.key.cmp(&right.key))
    });
    grouped.truncate(HISTORY_GROUP_CAP);
    grouped
}

fn endpoints_from(entries: &[HistoryEntry], limit: usize) -> Vec<HistoryEndpoint> {
    let mut endpoints: Vec<HistoryEndpoint> = Vec::new();
    for entry in entries {
        let path = entry
            .path
            .split('?')
            .next()
            .unwrap_or(entry.path.as_str())
            .to_string();
        if let Some(existing) = endpoints.iter_mut().find(|item| {
            item.method == entry.method && item.host == entry.host && item.path == path
        }) {
            existing.count += 1;
        } else {
            endpoints.push(HistoryEndpoint {
                method: entry.method.clone(),
                host: entry.host.clone(),
                path,
                count: 1,
                sample_id: entry.id.clone(),
            });
        }
    }
    endpoints.sort_by(|left, right| {
        right
            .count
            .cmp(&left.count)
            .then_with(|| left.host.cmp(&right.host))
            .then_with(|| left.path.cmp(&right.path))
    });
    endpoints.truncate(limit);
    endpoints
}

fn har_document(details: &[crate::database::HistoryDetail]) -> serde_json::Value {
    serde_json::json!({
        "log": {
            "version": "1.2",
            "creator": { "name": "Witness", "version": env!("CARGO_PKG_VERSION") },
            "entries": details.iter().map(har_entry).collect::<Vec<_>>()
        }
    })
}

fn har_entry(detail: &crate::database::HistoryDetail) -> serde_json::Value {
    let request_body = message_body(&detail.request);
    let response_body = message_body(&detail.response);
    let mut request = serde_json::json!({
        "method": detail.entry.method,
        "url": detail.entry.url,
        "httpVersion": http_version(&detail.request),
        "headers": header_pairs(&detail.request),
        "queryString": query_pairs(&detail.entry.url),
        "headersSize": -1,
        "bodySize": request_body.len(),
    });
    if !request_body.is_empty() {
        let (text, truncated) = lossy_text(request_body);
        request["postData"] = serde_json::json!({
            "mimeType": header_value(&detail.request, "content-type"),
            "text": text,
            "_truncated": truncated,
        });
    }
    let (response_text, response_truncated) = lossy_text(response_body);
    serde_json::json!({
        "startedDateTime": detail.entry.timestamp,
        "time": detail.entry.duration_ms,
        "request": request,
        "response": {
            "status": detail.entry.status,
            "statusText": "",
            "httpVersion": http_version(&detail.response),
            "headers": header_pairs(&detail.response),
            "content": {
                "size": response_body.len(),
                "mimeType": detail.entry.mime_type,
                "text": response_text,
                "_truncated": response_truncated,
            },
            "headersSize": -1,
            "bodySize": response_body.len(),
            "redirectURL": header_value(&detail.response, "location"),
        },
        "cache": {},
        "timings": { "send": 0, "wait": detail.entry.duration_ms, "receive": 0 }
    })
}

fn header_pairs(raw: &[u8]) -> Vec<serde_json::Value> {
    let (head, _) = split_http_message(raw);
    String::from_utf8_lossy(head)
        .split('\n')
        .skip(1)
        .filter_map(|line| {
            let line = line.trim_end_matches('\r');
            let (name, value) = line.split_once(':')?;
            Some(serde_json::json!({ "name": name.trim(), "value": value.trim() }))
        })
        .collect()
}

fn header_value(raw: &[u8], name: &str) -> String {
    let prefix = format!("{}:", name.to_ascii_lowercase());
    let (head, _) = split_http_message(raw);
    String::from_utf8_lossy(head)
        .split('\n')
        .find_map(|line| {
            let line = line.trim_end_matches('\r');
            line.to_ascii_lowercase()
                .starts_with(&prefix)
                .then(|| line[prefix.len()..].trim().to_string())
        })
        .unwrap_or_default()
}

fn query_pairs(url: &str) -> Vec<serde_json::Value> {
    url.split_once('?')
        .map(|(_, query)| query)
        .unwrap_or("")
        .split('&')
        .filter(|pair| !pair.is_empty())
        .map(|pair| {
            let (name, value) = pair.split_once('=').unwrap_or((pair, ""));
            serde_json::json!({ "name": name, "value": value })
        })
        .collect()
}

fn message_body(raw: &[u8]) -> &[u8] {
    split_http_message(raw).1
}

fn http_version(raw: &[u8]) -> String {
    let (head, _) = split_http_message(raw);
    let line = String::from_utf8_lossy(head)
        .lines()
        .next()
        .unwrap_or("")
        .to_string();
    line.split_whitespace()
        .find(|token| token.starts_with("HTTP/"))
        .unwrap_or("HTTP/1.1")
        .to_string()
}

fn lossy_text(bytes: &[u8]) -> (String, bool) {
    let truncated = bytes.len() > HISTORY_TEXT_CAP;
    let slice = if truncated {
        &bytes[..HISTORY_TEXT_CAP]
    } else {
        bytes
    };
    (String::from_utf8_lossy(slice).into_owned(), truncated)
}

fn curl_command(url: &str, request: &[u8]) -> String {
    let text = String::from_utf8_lossy(request);
    let (head, body) = text.split_once("\r\n\r\n").unwrap_or((text.as_ref(), ""));
    let mut lines = head.split("\r\n");
    let start = lines.next().unwrap_or("");
    let method = start.split_whitespace().next().unwrap_or("GET");
    let mut parts = vec![
        "curl".to_string(),
        "-X".to_string(),
        shell_quote(method),
        shell_quote(url),
    ];
    for header in lines {
        if header.is_empty() || header.to_ascii_lowercase().starts_with("content-length:") {
            continue;
        }
        parts.push("-H".to_string());
        parts.push(shell_quote(header));
    }
    if !body.is_empty() {
        parts.push("--data-binary".to_string());
        parts.push(shell_quote(body));
    }
    parts.join(" ")
}

fn shell_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

fn safe_token(value: &str) -> String {
    let token: String = value
        .chars()
        .take(24)
        .map(|ch| if ch.is_ascii_alphanumeric() { ch } else { '_' })
        .collect();
    if token.is_empty() {
        "entry".to_string()
    } else {
        token
    }
}

fn invalid(message: impl Into<String>) -> WitnessError {
    WitnessError::Other(anyhow::anyhow!(message.into()))
}

fn write_new_file(path: &Path, bytes: &[u8]) -> Result<()> {
    use std::io::Write;
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)?;
    file.write_all(bytes)?;
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::database::test_fixtures::{captured_at, domain_clause, Exchange, CAPTURE_DATE};
    use crate::test_support::temp_database;

    fn ids(page: &HistoryPage) -> Vec<&str> {
        page.entries.iter().map(|entry| entry.id.as_str()).collect()
    }

    fn query(database: &Database, filter: &HistoryFilter) -> Vec<String> {
        database
            .query_history_page(filter, 0, 100)
            .expect("query history")
            .entries
            .into_iter()
            .map(|entry| entry.id)
            .collect()
    }

    fn insert_in_order(database: &mut Database, exchanges: Vec<Exchange>) {
        for (minute, exchange) in exchanges.into_iter().enumerate() {
            exchange.at(captured_at(minute as u32)).insert(database);
        }
    }

    mod query_history_page {
        use super::*;

        #[test]
        fn filters_methods_ignoring_case() {
            let (_dir, mut database) = temp_database();
            insert_in_order(
                &mut database,
                vec![
                    Exchange::get("home", "example.com", "/"),
                    Exchange::get("login", "example.com", "/login").method("POST"),
                ],
            );
            let filter = HistoryFilter {
                methods: vec!["post".into()],
                ..HistoryFilter::default()
            };

            assert_eq!(query(&database, &filter), ["login"]);
        }

        #[test]
        fn host_filters_match_by_substring_exact_name_or_domain() {
            let (_dir, mut database) = temp_database();
            insert_in_order(
                &mut database,
                vec![
                    Exchange::get("apex", "example.com", "/"),
                    Exchange::get("subdomain", "api.example.com", "/"),
                    Exchange::get("port", "example.com:8443", "/"),
                    Exchange::get("lookalike", "notexample.com", "/"),
                ],
            );
            let filter = |host: &str, exact_host: bool, mode: Option<&str>| HistoryFilter {
                host: Some(host.into()),
                exact_host,
                host_mode: mode.map(str::to_owned),
                ..HistoryFilter::default()
            };
            let cases = [
                (
                    "substring",
                    filter("example.com", false, None),
                    vec!["apex", "subdomain", "port", "lookalike"],
                ),
                (
                    "exact host",
                    filter("EXAMPLE.COM", true, None),
                    vec!["apex"],
                ),
                (
                    "exact mode includes ports",
                    filter("example.com", false, Some("exact")),
                    vec!["apex", "port"],
                ),
                (
                    "domain mode",
                    filter("example.com", false, Some("domain")),
                    vec!["apex", "subdomain", "port"],
                ),
                (
                    "subdomain mode",
                    filter("example.com", false, Some("subdomain")),
                    vec!["subdomain"],
                ),
                (
                    "mode ignores the port of the pattern",
                    filter("example.com:8443", false, Some("exact")),
                    vec!["apex", "port"],
                ),
            ];

            for (name, filter, expected) in cases {
                assert_eq!(query(&database, &filter), expected, "{name}");
            }
        }

        #[test]
        fn rejects_an_invalid_host_mode() {
            let (_dir, database) = temp_database();
            let cases = [
                ("mode without host", None, "domain"),
                ("unknown mode", Some("example.com"), "regex"),
                ("wildcard pattern", Some("*.example.com"), "domain"),
            ];

            for (name, host, mode) in cases {
                let filter = HistoryFilter {
                    host: host.map(str::to_owned),
                    host_mode: Some(mode.into()),
                    ..HistoryFilter::default()
                };

                assert!(
                    database.query_history_page(&filter, 0, 100).is_err(),
                    "{name}"
                );
            }
        }

        #[test]
        fn path_filters_match_by_substring_prefix_or_exact_path() {
            let (_dir, mut database) = temp_database();
            insert_in_order(
                &mut database,
                vec![
                    Exchange::get("list", "example.com", "/api/users?page=2"),
                    Exchange::get("detail", "example.com", "/api/users/7"),
                    Exchange::get("admin", "example.com", "/admin/api"),
                ],
            );
            let cases = [
                (
                    "substring",
                    HistoryFilter {
                        path: Some("api".into()),
                        ..HistoryFilter::default()
                    },
                    vec!["list", "detail", "admin"],
                ),
                (
                    "prefix",
                    HistoryFilter {
                        path_prefix: Some("/api/".into()),
                        ..HistoryFilter::default()
                    },
                    vec!["list", "detail"],
                ),
                (
                    "exact path ignores the query",
                    HistoryFilter {
                        path_exact: Some("/api/users".into()),
                        ..HistoryFilter::default()
                    },
                    vec!["list"],
                ),
            ];

            for (name, filter, expected) in cases {
                assert_eq!(query(&database, &filter), expected, "{name}");
            }
        }

        #[test]
        fn treats_like_wildcards_in_text_filters_literally() {
            let (_dir, mut database) = temp_database();
            insert_in_order(
                &mut database,
                vec![
                    Exchange::get("percent", "example.com", "/reports/100%"),
                    Exchange::get("digits", "example.com", "/reports/1000"),
                    Exchange::get("underscore", "example.com", "/user_name"),
                    Exchange::get("letter", "example.com", "/userXname"),
                ],
            );

            for (needle, expected) in [("100%", "percent"), ("user_name", "underscore")] {
                let filter = HistoryFilter {
                    path: Some(needle.into()),
                    ..HistoryFilter::default()
                };

                assert_eq!(query(&database, &filter), [expected], "{needle}");
            }
        }

        #[test]
        fn extension_filters_ignore_case_dots_and_query_strings() {
            let (_dir, mut database) = temp_database();
            insert_in_order(
                &mut database,
                vec![
                    Exchange::get("script", "example.com", "/app.js"),
                    Exchange::get("versioned", "example.com", "/vendor.JS?v=2"),
                    Exchange::get("style", "example.com", "/site.css"),
                    Exchange::get("page", "example.com", "/index.html"),
                ],
            );
            let include = HistoryFilter {
                extensions: vec![".js".into()],
                ..HistoryFilter::default()
            };
            let exclude = HistoryFilter {
                exclude_extensions: vec!["js".into(), "CSS".into()],
                ..HistoryFilter::default()
            };

            assert_eq!(query(&database, &include), ["script", "versioned"]);
            assert_eq!(query(&database, &exclude), ["page"]);
        }

        #[test]
        fn rejects_an_extension_that_is_not_alphanumeric() {
            let (_dir, database) = temp_database();
            let filter = HistoryFilter {
                extensions: vec!["js'--".into()],
                ..HistoryFilter::default()
            };

            assert!(database.query_history_page(&filter, 0, 100).is_err());
        }

        #[test]
        fn status_filters_accept_an_inclusive_range_or_a_list_of_codes() {
            let (_dir, mut database) = temp_database();
            insert_in_order(
                &mut database,
                [200, 302, 404, 500]
                    .into_iter()
                    .map(|status| {
                        Exchange::get(&format!("status-{status}"), "example.com", "/")
                            .status(status)
                    })
                    .collect(),
            );
            let range = HistoryFilter {
                status_min: Some(302),
                status_max: Some(404),
                ..HistoryFilter::default()
            };
            let list = HistoryFilter {
                statuses: vec![200, 500],
                ..HistoryFilter::default()
            };

            assert_eq!(query(&database, &range), ["status-302", "status-404"]);
            assert_eq!(query(&database, &list), ["status-200", "status-500"]);
        }

        #[test]
        fn accepts_at_most_32_status_codes() {
            let (_dir, database) = temp_database();
            let filter = |count: u16| HistoryFilter {
                statuses: (200..200 + count).collect(),
                ..HistoryFilter::default()
            };

            assert!(database.query_history_page(&filter(32), 0, 100).is_ok());
            assert!(database.query_history_page(&filter(33), 0, 100).is_err());
        }

        #[test]
        fn filters_mime_types_by_substring() {
            let (_dir, mut database) = temp_database();
            insert_in_order(
                &mut database,
                vec![
                    Exchange::get("page", "example.com", "/"),
                    Exchange::get("api", "example.com", "/api").mime_type("application/json"),
                ],
            );
            let filter = HistoryFilter {
                mime_type: Some("json".into()),
                ..HistoryFilter::default()
            };

            assert_eq!(query(&database, &filter), ["api"]);
        }

        #[test]
        fn length_and_duration_ranges_are_inclusive() {
            let (_dir, mut database) = temp_database();
            insert_in_order(
                &mut database,
                vec![
                    Exchange::get("empty", "example.com", "/").duration_ms(20),
                    Exchange::get("small", "example.com", "/")
                        .response_body("x".repeat(10))
                        .duration_ms(150),
                    Exchange::get("large", "example.com", "/")
                        .response_body("x".repeat(100))
                        .duration_ms(900),
                ],
            );
            let length = HistoryFilter {
                min_length: Some(10),
                max_length: Some(100),
                ..HistoryFilter::default()
            };
            let duration = HistoryFilter {
                min_duration: Some(20),
                max_duration: Some(150),
                ..HistoryFilter::default()
            };

            assert_eq!(query(&database, &length), ["small", "large"]);
            assert_eq!(query(&database, &duration), ["empty", "small"]);
        }

        #[test]
        fn rejects_negative_range_bounds() {
            let (_dir, database) = temp_database();
            let cases = [
                HistoryFilter {
                    min_length: Some(-1),
                    ..HistoryFilter::default()
                },
                HistoryFilter {
                    max_duration: Some(-1),
                    ..HistoryFilter::default()
                },
            ];

            for filter in cases {
                assert!(database.query_history_page(&filter, 0, 100).is_err());
            }
        }

        #[test]
        fn until_a_date_includes_the_whole_day() {
            let (_dir, mut database) = temp_database();
            let next_day_midnight = "2026-03-03T00:00:00+00:00";
            Exchange::get("evening", "example.com", "/")
                .at(format!("{CAPTURE_DATE}T23:59:59+00:00"))
                .insert(&mut database);
            Exchange::get("next-day", "example.com", "/")
                .at(next_day_midnight)
                .insert(&mut database);
            let filter = HistoryFilter {
                until: Some(CAPTURE_DATE.into()),
                ..HistoryFilter::default()
            };

            assert_eq!(query(&database, &filter), ["evening"]);
        }

        #[test]
        fn since_accepts_a_utc_timestamp_with_a_z_suffix() {
            let (_dir, mut database) = temp_database();
            insert_in_order(
                &mut database,
                vec![
                    Exchange::get("before", "example.com", "/"),
                    Exchange::get("at", "example.com", "/"),
                    Exchange::get("after", "example.com", "/"),
                ],
            );
            let filter = HistoryFilter {
                since: Some(format!("{CAPTURE_DATE}T09:01:00Z")),
                ..HistoryFilter::default()
            };

            assert_eq!(query(&database, &filter), ["at", "after"]);
        }

        #[test]
        fn in_scope_only_leaves_out_out_of_scope_traffic() {
            let (_dir, mut database) = temp_database();
            insert_in_order(
                &mut database,
                vec![
                    Exchange::get("target", "example.com", "/").scoped(),
                    Exchange::get("third-party", "other.example.net", "/"),
                ],
            );
            let filter = HistoryFilter {
                in_scope_only: true,
                ..HistoryFilter::default()
            };

            assert_eq!(query(&database, &filter), ["target"]);
        }

        #[test]
        fn slice_mode_all_requires_every_slice_and_any_requires_one() {
            let (_dir, mut database) = temp_database();
            let auth = database
                .create_slice("Auth", vec![domain_clause("example.com")])
                .unwrap();
            let admin = database
                .create_slice("Admin", vec![domain_clause("example.com")])
                .unwrap();
            Exchange::get("login", "example.com", "/login")
                .at(captured_at(0))
                .insert_tagged(&mut database, std::slice::from_ref(&auth.id));
            Exchange::get("users", "example.com", "/admin/users")
                .at(captured_at(1))
                .insert_tagged(&mut database, &[auth.id, admin.id]);
            Exchange::get("home", "example.com", "/")
                .at(captured_at(2))
                .insert(&mut database);
            let filter = |mode: &str| HistoryFilter {
                slices: vec!["auth".into(), "ADMIN".into()],
                slice_mode: Some(mode.into()),
                ..HistoryFilter::default()
            };

            assert_eq!(query(&database, &filter("all")), ["users"]);
            assert_eq!(query(&database, &filter("any")), ["login", "users"]);
        }

        #[test]
        fn search_looks_in_the_url_and_headers_but_not_bodies_by_default() {
            let (_dir, mut database) = temp_database();
            insert_in_order(
                &mut database,
                vec![
                    Exchange::get("url", "example.com", "/reset?token=7f3a"),
                    Exchange::get("header", "example.com", "/")
                        .request_header("X-Reset-Token", "7f3a"),
                    Exchange::get("body", "example.com", "/").response_body("token=7f3a"),
                ],
            );
            let filter = HistoryFilter {
                search: Some("7F3A".into()),
                ..HistoryFilter::default()
            };

            assert_eq!(query(&database, &filter), ["url", "header"]);
        }

        #[test]
        fn search_in_a_body_reads_the_stored_body_files() {
            let (_dir, mut database) = temp_database();
            insert_in_order(
                &mut database,
                vec![
                    Exchange::get("page", "example.com", "/").response_body("<p>Welcome</p>"),
                    Exchange::get("form", "example.com", "/account")
                        .response_body(r#"<input name="csrf_token" value="7f3a">"#),
                ],
            );
            let filter = HistoryFilter {
                search: Some("CSRF_TOKEN".into()),
                search_in: vec!["responseBody".into()],
                ..HistoryFilter::default()
            };

            assert_eq!(query(&database, &filter), ["form"]);
        }

        #[test]
        fn search_reports_a_snippet_around_the_match() {
            let (_dir, mut database) = temp_database();
            Exchange::get("account", "example.com", "/account")
                .response_header("Set-Cookie", "csrf_token=7f3a; Path=/")
                .insert(&mut database);
            let metadata_search = HistoryFilter {
                search: Some("csrf_token".into()),
                ..HistoryFilter::default()
            };
            let message_scan = HistoryFilter {
                search_in: vec!["responseHeaders".into(), "responseBody".into()],
                ..metadata_search.clone()
            };

            for filter in [metadata_search, message_scan] {
                let page = database.query_history_page(&filter, 0, 100).unwrap();
                let snippet = page.entries[0].match_snippet.as_deref().unwrap_or_default();

                assert!(snippet.contains("Set-Cookie: csrf_token=7f3a"), "{snippet}");
            }
        }

        #[test]
        fn rejects_an_unknown_search_surface() {
            let (_dir, database) = temp_database();
            let filter = HistoryFilter {
                search: Some("token".into()),
                search_in: vec!["cookies".into()],
                ..HistoryFilter::default()
            };

            assert!(database.query_history_page(&filter, 0, 100).is_err());
        }

        #[test]
        fn accepts_text_filters_up_to_512_characters() {
            let (_dir, database) = temp_database();
            let filter = |length: usize| HistoryFilter {
                search: Some("a".repeat(length)),
                ..HistoryFilter::default()
            };

            assert!(database.query_history_page(&filter(512), 0, 100).is_ok());
            assert!(database.query_history_page(&filter(513), 0, 100).is_err());
        }

        #[test]
        fn header_filter_matches_a_header_name_in_either_message() {
            let (_dir, mut database) = temp_database();
            insert_in_order(
                &mut database,
                vec![
                    Exchange::get("request", "example.com", "/").request_header("X-Api-Key", "k1"),
                    Exchange::get("response", "example.com", "/")
                        .response_header("X-Api-Key", "k1"),
                    Exchange::get("in-value", "example.com", "/")
                        .request_header("Referer", "https://example.com/?X-Api-Key"),
                ],
            );
            let filter = HistoryFilter {
                header: Some(HistoryHeaderFilter {
                    name: "x-api-key".into(),
                    ..HistoryHeaderFilter::default()
                }),
                ..HistoryFilter::default()
            };

            assert_eq!(query(&database, &filter), ["request", "response"]);
        }

        #[test]
        fn header_filter_side_limits_the_match_to_one_message() {
            let (_dir, mut database) = temp_database();
            insert_in_order(
                &mut database,
                vec![
                    Exchange::get("request", "example.com", "/").request_header("X-Api-Key", "k1"),
                    Exchange::get("response", "example.com", "/")
                        .response_header("X-Api-Key", "k1"),
                ],
            );
            let filter = HistoryFilter {
                header: Some(HistoryHeaderFilter {
                    name: "X-Api-Key".into(),
                    side: "response".into(),
                    ..HistoryHeaderFilter::default()
                }),
                ..HistoryFilter::default()
            };

            assert_eq!(query(&database, &filter), ["response"]);
        }

        #[test]
        fn header_filter_value_must_match_the_whole_value() {
            let (_dir, mut database) = temp_database();
            insert_in_order(
                &mut database,
                vec![
                    Exchange::get("admin", "example.com", "/").request_header("X-Role", "admin"),
                    Exchange::get("longer", "example.com", "/")
                        .request_header("X-Role", "administrator"),
                ],
            );
            let filter = HistoryFilter {
                header: Some(HistoryHeaderFilter {
                    name: "X-Role".into(),
                    value: Some("admin".into()),
                    side: String::new(),
                }),
                ..HistoryFilter::default()
            };

            assert_eq!(query(&database, &filter), ["admin"]);
        }

        #[test]
        fn rejects_a_header_filter_with_an_invalid_name() {
            let (_dir, database) = temp_database();
            let filter = HistoryFilter {
                header: Some(HistoryHeaderFilter {
                    name: "X-Api-Key: k1".into(),
                    ..HistoryHeaderFilter::default()
                }),
                ..HistoryFilter::default()
            };

            assert!(database.query_history_page(&filter, 0, 100).is_err());
        }

        #[test]
        fn substring_filter_matches_exact_bytes_in_one_message() {
            let (_dir, mut database) = temp_database();
            insert_in_order(
                &mut database,
                vec![
                    Exchange::get("response", "example.com", "/me")
                        .response_body(r#"{"role":"admin"}"#),
                    Exchange::get("request", "example.com", "/me")
                        .method("PUT")
                        .request_body(r#"{"role":"admin"}"#),
                    Exchange::get("other-case", "example.com", "/me")
                        .response_body(r#"{"role":"Admin"}"#),
                ],
            );
            let filter = HistoryFilter {
                substring: Some(HistorySubstringFilter {
                    value: r#""role":"admin""#.into(),
                    side: "response".into(),
                }),
                ..HistoryFilter::default()
            };

            assert_eq!(query(&database, &filter), ["response"]);
        }

        #[test]
        fn substring_filter_matches_across_the_end_of_the_headers() {
            let (_dir, mut database) = temp_database();
            Exchange::get("json", "example.com", "/me")
                .response_body(r#"{"role":"admin"}"#)
                .insert(&mut database);
            let filter = HistoryFilter {
                substring: Some(HistorySubstringFilter {
                    value: "\r\n\r\n{\"role\"".into(),
                    side: "response".into(),
                }),
                ..HistoryFilter::default()
            };

            assert_eq!(query(&database, &filter), ["json"]);
        }

        #[test]
        fn rejects_a_substring_filter_without_a_side() {
            let (_dir, database) = temp_database();
            let filter = HistoryFilter {
                substring: Some(HistorySubstringFilter {
                    value: "admin".into(),
                    side: String::new(),
                }),
                ..HistoryFilter::default()
            };

            assert!(database.query_history_page(&filter, 0, 100).is_err());
        }

        #[test]
        fn pages_results_and_reports_the_total_match_count() {
            let message_filter = HistoryFilter {
                header: Some(HistoryHeaderFilter {
                    name: "Content-Type".into(),
                    ..HistoryHeaderFilter::default()
                }),
                ..HistoryFilter::default()
            };
            let (_dir, mut database) = temp_database();
            insert_in_order(
                &mut database,
                (1..=5)
                    .map(|page| Exchange::get(&format!("page-{page}"), "example.com", "/"))
                    .collect(),
            );

            for filter in [HistoryFilter::default(), message_filter] {
                let page = database.query_history_page(&filter, 1, 2).unwrap();

                assert_eq!(ids(&page), ["page-2", "page-3"]);
                assert_eq!(page.total, 5);
            }
        }

        #[test]
        fn orders_by_capture_time_unless_another_column_is_requested() {
            let (_dir, mut database) = temp_database();
            Exchange::get("later", "example.com", "/")
                .status(404)
                .at(captured_at(5))
                .insert(&mut database);
            Exchange::get("earlier", "example.com", "/")
                .status(200)
                .at(captured_at(1))
                .insert(&mut database);
            let by_status = HistoryFilter {
                sort_by: Some("status".into()),
                sort_descending: true,
                ..HistoryFilter::default()
            };

            assert_eq!(
                query(&database, &HistoryFilter::default()),
                ["earlier", "later"]
            );
            assert_eq!(query(&database, &by_status), ["later", "earlier"]);
        }
    }

    mod summarize_history {
        use super::*;

        fn mixed_traffic(database: &mut Database) {
            insert_in_order(
                database,
                vec![
                    Exchange::get("home", "example.com", "/"),
                    Exchange::get("login", "example.com", "/login")
                        .method("POST")
                        .request_header("Cookie", "session=1"),
                    Exchange::get("users", "api.example.com", "/users")
                        .mime_type("application/json")
                        .request_header("Cookie", "session=1"),
                ],
            );
        }

        fn counts(groups: &[HistoryCount]) -> Vec<(&str, u64)> {
            groups
                .iter()
                .map(|group| (group.key.as_str(), group.count))
                .collect()
        }

        #[test]
        fn counts_entries_per_host_most_common_first() {
            let (_dir, mut database) = temp_database();
            mixed_traffic(&mut database);

            let summary = database
                .summarize_history(&HistoryFilter::default())
                .unwrap();

            assert_eq!(
                counts(&summary.by_host),
                [("example.com", 2), ("api.example.com", 1)]
            );
        }

        #[test]
        fn counts_only_entries_that_match_a_header_filter() {
            let (_dir, mut database) = temp_database();
            mixed_traffic(&mut database);
            let filter = HistoryFilter {
                header: Some(HistoryHeaderFilter {
                    name: "Cookie".into(),
                    side: "request".into(),
                    ..HistoryHeaderFilter::default()
                }),
                ..HistoryFilter::default()
            };

            let summary = database.summarize_history(&filter).unwrap();

            assert_eq!(summary.total, 2);
            assert_eq!(counts(&summary.by_method), [("GET", 1), ("POST", 1)]);
        }
    }

    mod list_history_endpoints {
        use super::*;

        fn endpoint_counts(page: &HistoryEndpointPage) -> Vec<(&str, &str, u64)> {
            page.endpoints
                .iter()
                .map(|endpoint| {
                    (
                        endpoint.method.as_str(),
                        endpoint.path.as_str(),
                        endpoint.count,
                    )
                })
                .collect()
        }

        fn user_traffic(database: &mut Database) {
            insert_in_order(
                database,
                vec![
                    Exchange::get("users-1", "example.com", "/users?page=1"),
                    Exchange::get("users-2", "example.com", "/users?page=2"),
                    Exchange::get("create-user", "example.com", "/users").method("POST"),
                ],
            );
        }

        #[test]
        fn groups_requests_by_method_and_path_without_the_query() {
            let (_dir, mut database) = temp_database();
            user_traffic(&mut database);

            let page = database
                .list_history_endpoints(&HistoryFilter::default(), 100)
                .unwrap();

            assert_eq!(
                endpoint_counts(&page),
                [("GET", "/users", 2), ("POST", "/users", 1)]
            );
        }

        #[test]
        fn groups_the_same_way_when_scanning_message_bodies() {
            let (_dir, mut database) = temp_database();
            user_traffic(&mut database);
            let filter = HistoryFilter {
                search: Some("/users".into()),
                search_in: vec!["path".into(), "requestBody".into()],
                ..HistoryFilter::default()
            };

            let page = database.list_history_endpoints(&filter, 100).unwrap();

            assert_eq!(
                endpoint_counts(&page),
                [("GET", "/users", 2), ("POST", "/users", 1)]
            );
        }
    }

    mod history_neighbors {
        use super::*;

        fn browsing_session(database: &mut Database) {
            insert_in_order(
                database,
                vec![
                    Exchange::get("home", "example.com", "/"),
                    Exchange::get("analytics", "other.example.com", "/collect"),
                    Exchange::get("login", "example.com", "/login"),
                    Exchange::get("account", "example.com", "/account"),
                    Exchange::get("logout", "example.com", "/logout"),
                ],
            );
        }

        fn neighbor_ids(entries: &[HistoryEntry]) -> Vec<&str> {
            entries.iter().map(|entry| entry.id.as_str()).collect()
        }

        #[test]
        fn lists_entries_captured_just_before_and_after_in_time_order() {
            let (_dir, mut database) = temp_database();
            browsing_session(&mut database);

            let neighbors = database
                .history_neighbors("login", 2, 1, false)
                .unwrap()
                .unwrap();

            assert_eq!(neighbor_ids(&neighbors.before), ["home", "analytics"]);
            assert_eq!(neighbor_ids(&neighbors.after), ["account"]);
        }

        #[test]
        fn can_stay_on_the_host_of_the_selected_entry() {
            let (_dir, mut database) = temp_database();
            browsing_session(&mut database);

            let neighbors = database
                .history_neighbors("login", 1, 0, true)
                .unwrap()
                .unwrap();

            assert_eq!(neighbor_ids(&neighbors.before), ["home"]);
        }

        #[test]
        fn orders_entries_with_the_same_timestamp_by_capture_order() {
            let (_dir, mut database) = temp_database();
            for id in ["first", "second", "third"] {
                Exchange::get(id, "example.com", "/").insert(&mut database);
            }

            let neighbors = database
                .history_neighbors("second", 5, 5, false)
                .unwrap()
                .unwrap();

            assert_eq!(neighbor_ids(&neighbors.before), ["first"]);
            assert_eq!(neighbor_ids(&neighbors.after), ["third"]);
        }

        #[test]
        fn returns_none_for_an_unknown_entry() {
            let (_dir, database) = temp_database();

            assert!(database
                .history_neighbors("unknown", 1, 1, false)
                .unwrap()
                .is_none());
        }
    }

    mod delete_exchanges {
        use super::*;

        #[test]
        fn reports_which_ids_were_deleted_and_which_were_missing() {
            let (_dir, mut database) = temp_database();
            Exchange::get("login", "example.com", "/login").insert(&mut database);

            let result = database
                .delete_exchanges(&["login".into(), "unknown".into()])
                .unwrap();

            assert_eq!(result.deleted, ["login"]);
            assert_eq!(result.missing, ["unknown"]);
        }

        #[test]
        fn removes_the_body_files_of_deleted_entries() {
            let (_dir, mut database) = temp_database();
            Exchange::get("login", "example.com", "/login")
                .response_body("<html></html>")
                .insert(&mut database);
            let response_body = database
                .body_store()
                .path(crate::database::BodyKind::Response, "login-response");

            database.delete_exchanges(&["login".into()]).unwrap();

            assert!(!response_body.exists());
        }

        #[test]
        fn rejects_more_than_500_ids() {
            let (_dir, mut database) = temp_database();
            let ids: Vec<String> = (0..501).map(|index| format!("entry-{index}")).collect();

            assert!(database.delete_exchanges(&ids).is_err());
        }
    }

    mod export_history {
        use super::*;

        fn export(
            database: &Database,
            ids: &[&str],
            format: &str,
            path: &Path,
        ) -> Result<HistoryExportResult> {
            let ids: Vec<String> = ids.iter().map(|id| id.to_string()).collect();
            database.export_history(&HistoryFilter::default(), &ids, format, path, 100)
        }

        fn signup() -> Exchange {
            Exchange::get("signup", "example.com", "/signup?ref=newsletter")
                .method("POST")
                .request_header("Content-Type", "application/json")
                .request_header("Content-Length", "21")
                .request_body(r#"{"name":"O'Brien"}"#)
                .status(201)
                .mime_type("application/json")
                .response_body(r#"{"id":"user-7"}"#)
        }

        fn har_entry(dir: &Path, database: &mut Database) -> serde_json::Value {
            signup().insert(database);
            let path = dir.join("history.har");
            export(database, &["signup"], "har", &path).unwrap();
            let document: serde_json::Value =
                serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
            document["log"]["entries"][0].clone()
        }

        #[test]
        fn rejects_an_unknown_format() {
            let (dir, database) = temp_database();

            let result = export(&database, &[], "csv", &dir.path().join("history.csv"));

            assert!(result.is_err());
        }

        #[test]
        fn rejects_a_relative_path() {
            let (_dir, database) = temp_database();

            assert!(export(&database, &[], "har", Path::new("history.har")).is_err());
        }

        #[test]
        fn refuses_to_write_over_the_project_database() {
            let (dir, mut database) = temp_database();
            signup().insert(&mut database);
            let target = crate::database::project_database_path(dir.path());

            let result = export(&database, &["signup"], "har", &target);

            assert!(result.is_err());
        }

        #[test]
        fn refuses_to_overwrite_an_existing_file() {
            let (dir, mut database) = temp_database();
            signup().insert(&mut database);
            let target = dir.path().join("history.har");
            fs::write(&target, "existing report").unwrap();

            let result = export(&database, &["signup"], "har", &target);

            assert!(result.is_err());
            assert_eq!(fs::read_to_string(target).unwrap(), "existing report");
        }

        #[test]
        fn fails_when_an_explicit_id_is_unknown() {
            let (dir, mut database) = temp_database();
            signup().insert(&mut database);

            let result = export(
                &database,
                &["signup", "unknown"],
                "har",
                &dir.path().join("history.har"),
            );

            assert!(result.is_err());
        }

        #[test]
        fn marks_the_export_truncated_when_more_entries_match_than_the_limit() {
            let (dir, mut database) = temp_database();
            insert_in_order(
                &mut database,
                vec![
                    Exchange::get("home", "example.com", "/"),
                    Exchange::get("login", "example.com", "/login"),
                ],
            );

            let result = database
                .export_history(
                    &HistoryFilter::default(),
                    &[],
                    "har",
                    &dir.path().join("history.har"),
                    1,
                )
                .unwrap();

            assert_eq!(result.count, 1);
            assert!(result.truncated);
        }

        #[test]
        fn har_includes_the_request_body_as_post_data() {
            let (dir, mut database) = temp_database();

            let entry = har_entry(dir.path(), &mut database);

            assert_eq!(
                entry["request"]["postData"]["text"],
                r#"{"name":"O'Brien"}"#
            );
            assert_eq!(entry["request"]["postData"]["mimeType"], "application/json");
        }

        #[test]
        fn har_splits_the_query_string_into_name_value_pairs() {
            let (dir, mut database) = temp_database();

            let entry = har_entry(dir.path(), &mut database);

            assert_eq!(
                entry["request"]["queryString"],
                serde_json::json!([{ "name": "ref", "value": "newsletter" }])
            );
        }

        #[test]
        fn har_includes_the_response_status_and_body() {
            let (dir, mut database) = temp_database();

            let entry = har_entry(dir.path(), &mut database);

            assert_eq!(entry["response"]["status"], 201);
            assert_eq!(entry["response"]["content"]["text"], r#"{"id":"user-7"}"#);
        }

        #[test]
        fn curl_escapes_single_quotes_for_the_shell() {
            let (dir, mut database) = temp_database();
            signup().insert(&mut database);
            let path = dir.path().join("history.sh");

            export(&database, &["signup"], "curl", &path).unwrap();

            let script = fs::read_to_string(path).unwrap();
            assert!(
                script.contains(r#"--data-binary '{"name":"O'\''Brien"}'"#),
                "{script}"
            );
        }

        #[test]
        fn curl_leaves_out_the_content_length_header() {
            let (dir, mut database) = temp_database();
            signup().insert(&mut database);
            let path = dir.path().join("history.sh");

            export(&database, &["signup"], "curl", &path).unwrap();

            let script = fs::read_to_string(path).unwrap();
            assert!(
                !script.to_ascii_lowercase().contains("content-length"),
                "{script}"
            );
        }

        #[test]
        fn raw_writes_each_message_to_a_file_listed_in_the_index() {
            let (dir, mut database) = temp_database();
            let exchange = signup();
            let mut expected_request = exchange.request_head();
            expected_request.extend_from_slice(br#"{"name":"O'Brien"}"#);
            exchange.insert(&mut database);
            let target = dir.path().join("raw-export");

            export(&database, &["signup"], "raw", &target).unwrap();

            let index: serde_json::Value =
                serde_json::from_slice(&fs::read(target.join("index.json")).unwrap()).unwrap();
            let request_file = index[0]["request"].as_str().unwrap();
            assert_eq!(
                fs::read(target.join(request_file)).unwrap(),
                expected_request
            );
        }
    }
}
