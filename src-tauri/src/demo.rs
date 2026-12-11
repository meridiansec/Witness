//! Seeds the guided tour's demo project: a temporary session filled with
//! made-up traffic, scope rules, slices and JScout findings supplied by the UI.

use std::{
    collections::{HashMap, HashSet},
    path::Path,
};

use serde::Deserialize;

use crate::{
    database::{
        jscout::{NewFinding, ScanOutcome},
        split_http_message, BodyKind, Database, RequestMeta, ResponseMeta,
    },
    error::{Result, WitnessError},
    plugins::jscout::scanner::{FindingKind, Severity},
    project::DEMO_MARKER,
    slices::SliceClause,
};

pub const MAX_DEMO_EXCHANGES: usize = 500;
pub const MAX_DEMO_MESSAGE_BYTES: usize = 1024 * 1024;
const MAX_EXCHANGE_ID_LEN: usize = 100;
const DEFAULT_MIME_TYPE: &str = "application/octet-stream";

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DemoSeed {
    pub scope: Vec<DemoScopeEntry>,
    pub slices: Vec<DemoSlice>,
    pub exchanges: Vec<DemoExchange>,
    pub jscout: Vec<DemoJscoutScan>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DemoScopeEntry {
    pub pattern: String,
    pub is_regex: bool,
    pub include_subdomains: bool,
    pub is_in_scope: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DemoSlice {
    pub name: String,
    pub clauses: Vec<SliceClause>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DemoExchange {
    pub id: String,
    pub method: String,
    pub url: String,
    pub timestamp: String,
    pub duration_ms: u64,
    pub scoped: bool,
    #[serde(with = "crate::http::base64_bytes")]
    pub request: Vec<u8>,
    #[serde(with = "crate::http::base64_bytes")]
    pub response: Vec<u8>,
    pub slice_names: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DemoJscoutScan {
    pub request_id: String,
    pub targets: String,
    pub findings: Vec<DemoFinding>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DemoFinding {
    pub kind: String,
    pub label: String,
    pub value: String,
    pub context: String,
    pub line: u32,
    pub severity: String,
}

fn invalid(message: impl Into<String>) -> WitnessError {
    WitnessError::Project(format!("invalid demo data: {}", message.into()))
}

/// The parts of an exchange that are derived from its URL and raw messages.
struct ExchangeFacts {
    host: String,
    path: String,
    status: u16,
    mime_type: String,
}

fn valid_exchange_id(id: &str) -> bool {
    (1..=MAX_EXCHANGE_ID_LEN).contains(&id.len())
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
}

fn response_status(head: &[u8]) -> Option<u16> {
    let line = head.split(|byte| *byte == b'\n').next()?;
    let line = std::str::from_utf8(line).ok()?;
    let mut parts = line.split_ascii_whitespace();
    if !parts.next()?.starts_with("HTTP/") {
        return None;
    }
    parts
        .next()?
        .parse()
        .ok()
        .filter(|status| (100..=999).contains(status))
}

fn response_mime_type(head: &[u8]) -> String {
    String::from_utf8_lossy(head)
        .lines()
        .skip(1)
        .filter_map(|line| line.split_once(':'))
        .find(|(name, _)| name.trim().eq_ignore_ascii_case("content-type"))
        .and_then(|(_, value)| value.split(';').next())
        .map(str::trim)
        .filter(|mime| !mime.is_empty())
        .unwrap_or(DEFAULT_MIME_TYPE)
        .to_string()
}

fn exchange_facts(exchange: &DemoExchange) -> Result<ExchangeFacts> {
    let id = &exchange.id;
    if exchange.method.is_empty()
        || !exchange
            .method
            .bytes()
            .all(|byte| byte.is_ascii_alphabetic())
    {
        return Err(invalid(format!("exchange {id} has an invalid method")));
    }
    let url = reqwest::Url::parse(&exchange.url)
        .ok()
        .filter(|url| matches!(url.scheme(), "http" | "https"))
        .ok_or_else(|| invalid(format!("exchange {id} needs an absolute http or https URL")))?;
    let host = url
        .host_str()
        .filter(|host| !host.is_empty())
        .ok_or_else(|| invalid(format!("exchange {id} has a URL without a host")))?
        .to_string();
    let path = match url.query() {
        Some(query) => format!("{}?{query}", url.path()),
        None => url.path().to_string(),
    };
    if chrono::DateTime::parse_from_rfc3339(&exchange.timestamp).is_err() {
        return Err(invalid(format!(
            "exchange {id} has a timestamp that is not RFC 3339"
        )));
    }
    for (label, message) in [
        ("request", &exchange.request),
        ("response", &exchange.response),
    ] {
        if message.len() > MAX_DEMO_MESSAGE_BYTES {
            return Err(invalid(format!(
                "the {label} of exchange {id} is larger than {MAX_DEMO_MESSAGE_BYTES} bytes"
            )));
        }
    }
    let (response_head, _) = split_http_message(&exchange.response);
    let status = response_status(response_head)
        .ok_or_else(|| invalid(format!("the response of exchange {id} has no status line")))?;
    Ok(ExchangeFacts {
        host,
        path,
        status,
        mime_type: response_mime_type(response_head),
    })
}

fn parse_finding(request_id: &str, finding: &DemoFinding) -> Result<NewFinding> {
    let kind: FindingKind = serde_json::from_value(finding.kind.as_str().into()).map_err(|_| {
        invalid(format!(
            "finding kind {:?} on exchange {request_id} is not one JScout reports",
            finding.kind
        ))
    })?;
    let severity: Severity =
        serde_json::from_value(finding.severity.as_str().into()).map_err(|_| {
            invalid(format!(
                "finding severity {:?} on exchange {request_id} is not one JScout reports",
                finding.severity
            ))
        })?;
    Ok(NewFinding {
        kind: kind.as_str().into(),
        label: finding.label.clone(),
        value: finding.value.clone(),
        context: finding.context.clone(),
        line: finding.line,
        severity: severity.as_str().into(),
    })
}

/// Everything in a seed that was checked and derived before anything is written.
struct Plan {
    exchanges: Vec<ExchangeFacts>,
    scans: Vec<Vec<NewFinding>>,
}

fn plan(seed: &DemoSeed) -> Result<Plan> {
    if seed.exchanges.len() > MAX_DEMO_EXCHANGES {
        return Err(invalid(format!(
            "at most {MAX_DEMO_EXCHANGES} exchanges are allowed"
        )));
    }
    for entry in &seed.scope {
        crate::scope::validate(&entry.pattern, entry.is_regex)
            .map_err(|error| invalid(format!("scope pattern {:?}: {error}", entry.pattern)))?;
    }
    let mut slice_names = HashSet::new();
    for slice in &seed.slices {
        if !slice_names.insert(slice.name.as_str()) {
            return Err(invalid(format!("slice {:?} is listed twice", slice.name)));
        }
    }
    let mut ids = HashSet::new();
    let mut exchanges = Vec::with_capacity(seed.exchanges.len());
    for exchange in &seed.exchanges {
        if !valid_exchange_id(&exchange.id) {
            return Err(invalid(format!(
                "exchange id {:?} must be 1 to {MAX_EXCHANGE_ID_LEN} letters, digits, '_' or '-'",
                exchange.id
            )));
        }
        if !ids.insert(exchange.id.as_str()) {
            return Err(invalid(format!(
                "exchange id {} is used twice",
                exchange.id
            )));
        }
        if let Some(unknown) = exchange
            .slice_names
            .iter()
            .find(|name| !slice_names.contains(name.as_str()))
        {
            return Err(invalid(format!(
                "exchange {} names the unknown slice {unknown:?}",
                exchange.id
            )));
        }
        exchanges.push(exchange_facts(exchange)?);
    }
    let mut scans = Vec::with_capacity(seed.jscout.len());
    for scan in &seed.jscout {
        if !ids.contains(scan.request_id.as_str()) {
            return Err(invalid(format!(
                "JScout results refer to the unknown exchange {:?}",
                scan.request_id
            )));
        }
        scans.push(
            scan.findings
                .iter()
                .map(|finding| parse_finding(&scan.request_id, finding))
                .collect::<Result<Vec<_>>>()?,
        );
    }
    Ok(Plan { exchanges, scans })
}

/// Checks a seed without writing anything.
pub fn validate(seed: &DemoSeed) -> Result<()> {
    plan(seed).map(|_| ())
}

/// Writes the seed into `database`. The seed is validated in full first, so
/// invalid input leaves the database untouched.
pub fn seed_database(database: &mut Database, seed: &DemoSeed) -> Result<()> {
    let plan = plan(seed)?;
    for entry in &seed.scope {
        database.add_scope(
            &entry.pattern,
            entry.is_regex,
            entry.include_subdomains,
            entry.is_in_scope,
        )?;
    }
    let mut slice_ids = HashMap::new();
    for slice in &seed.slices {
        let record = database.create_slice(&slice.name, slice.clauses.clone())?;
        slice_ids.insert(slice.name.as_str(), record.id);
    }
    for (exchange, facts) in seed.exchanges.iter().zip(plan.exchanges) {
        let (request_head, request_body) = split_http_message(&exchange.request);
        let (response_head, response_body) = split_http_message(&exchange.response);
        let response_id = format!("{}-response", exchange.id);
        let store = database.body_store();
        let request_path = store.write_body(BodyKind::Request, &exchange.id, request_body)?;
        let response_path = store.write_body(BodyKind::Response, &response_id, response_body)?;
        let request = RequestMeta {
            id: exchange.id.clone(),
            url: exchange.url.clone(),
            method: exchange.method.clone(),
            host: facts.host,
            path: facts.path,
            ip: None,
            timestamp: exchange.timestamp.clone(),
            headers: request_head.to_vec(),
            body_path: request_path,
            scoped: exchange.scoped,
        };
        let response = ResponseMeta {
            id: response_id,
            request_id: exchange.id.clone(),
            status: facts.status,
            mime_type: facts.mime_type,
            duration_ms: exchange.duration_ms,
            size: response_body.len(),
            headers: response_head.to_vec(),
            body_path: response_path,
        };
        let tags: Vec<String> = exchange
            .slice_names
            .iter()
            .filter_map(|name| slice_ids.get(name.as_str()).cloned())
            .collect();
        database.insert_exchange_tagged(&request, &response, &tags)?;
    }
    for (scan, findings) in seed.jscout.iter().zip(plan.scans) {
        database.jscout_record_scan(
            &scan.request_id,
            ScanOutcome::Scanned,
            "",
            &scan.targets,
            &findings,
        )?;
    }
    Ok(())
}

/// Marks the working copy at `project` as a demo session and seeds its database.
pub fn seed_working_copy(project: &Path, seed: &DemoSeed) -> Result<()> {
    std::fs::write(project.join(DEMO_MARKER), b"")?;
    let mut database = Database::open(project)?;
    seed_database(&mut database, seed)
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::{
        database::{jscout::JscoutFindingFilter, HistoryFilter},
        history::HistoryEntry,
        slices::{HostMode, SlicePredicate},
        test_support::temp_database,
    };

    const LOGIN_ID: &str = "demo-login";
    const LOGIN_RESPONSE_BODY: &[u8] = br#"{"token":"eyJhbGciOiJIUzI1NiJ9"}"#;

    fn login() -> DemoExchange {
        let mut response =
            b"HTTP/1.1 201 Created\r\nContent-Type: application/json; charset=utf-8\r\n\r\n"
                .to_vec();
        response.extend_from_slice(LOGIN_RESPONSE_BODY);
        DemoExchange {
            id: LOGIN_ID.into(),
            method: "POST".into(),
            url: "https://api.example.com/v1/login?next=%2Fhome".into(),
            timestamp: "2026-01-15T09:30:00Z".into(),
            duration_ms: 42,
            scoped: true,
            request: b"POST /v1/login?next=%2Fhome HTTP/1.1\r\nHost: api.example.com\r\n\r\n{\"user\":\"alice\"}".to_vec(),
            response,
            slice_names: vec!["Auth".into()],
        }
    }

    fn auth_slice() -> DemoSlice {
        DemoSlice {
            name: "Auth".into(),
            clauses: vec![SliceClause {
                negated: false,
                predicate: SlicePredicate::Host {
                    value: "api.example.com".into(),
                    mode: HostMode::Exact,
                },
            }],
        }
    }

    fn leaked_key() -> DemoFinding {
        DemoFinding {
            kind: "secret".into(),
            label: "AWS access key".into(),
            value: "AKIAIOSFODNN7EXAMPLE".into(),
            context: "const key = \"AKIAIOSFODNN7EXAMPLE\";".into(),
            line: 12,
            severity: "high".into(),
        }
    }

    fn seed() -> DemoSeed {
        DemoSeed {
            scope: vec![DemoScopeEntry {
                pattern: "example.com".into(),
                is_regex: false,
                include_subdomains: true,
                is_in_scope: true,
            }],
            slices: vec![auth_slice()],
            exchanges: vec![login()],
            jscout: vec![DemoJscoutScan {
                request_id: LOGIN_ID.into(),
                targets: "{}".into(),
                findings: vec![leaked_key()],
            }],
        }
    }

    fn history(database: &Database) -> Vec<HistoryEntry> {
        database
            .query_history(&HistoryFilter::default(), 0, 100)
            .expect("query history")
    }

    fn seeded_login() -> (tempfile::TempDir, Database, HistoryEntry) {
        let (dir, mut database) = temp_database();
        seed_database(&mut database, &seed()).expect("seed demo data");
        let entry = history(&database).remove(0);
        (dir, database, entry)
    }

    mod demo_seed {
        use super::*;

        #[test]
        fn reads_camel_case_fields_and_base64_messages() {
            let json = serde_json::json!({
                "scope": [{
                    "pattern": "example.com",
                    "isRegex": false,
                    "includeSubdomains": true,
                    "isInScope": true
                }],
                "slices": [{
                    "name": "Auth",
                    "clauses": [{
                        "negated": false,
                        "predicate": { "kind": "host", "value": "api.example.com", "mode": "exact" }
                    }]
                }],
                "exchanges": [{
                    "id": LOGIN_ID,
                    "method": "GET",
                    "url": "https://api.example.com/",
                    "timestamp": "2026-01-15T09:30:00Z",
                    "durationMs": 42,
                    "scoped": true,
                    "request": "R0VUIC8gSFRUUC8xLjENCg0K",
                    "response": "SFRUUC8xLjEgMjAwIE9LDQoNCg==",
                    "sliceNames": ["Auth"]
                }],
                "jscout": [{
                    "requestId": LOGIN_ID,
                    "targets": "{}",
                    "findings": [{
                        "kind": "secret",
                        "label": "AWS access key",
                        "value": "AKIAIOSFODNN7EXAMPLE",
                        "context": "",
                        "line": 12,
                        "severity": "high"
                    }]
                }]
            });

            let seed: DemoSeed = serde_json::from_value(json).expect("deserialize seed");

            assert_eq!(seed.exchanges[0].request, b"GET / HTTP/1.1\r\n\r\n");
            assert_eq!(seed.exchanges[0].response, b"HTTP/1.1 200 OK\r\n\r\n");
            assert_eq!(seed.slices[0].clauses, auth_slice().clauses);
            assert!(validate(&seed).is_ok());
        }

        #[test]
        fn rejects_a_field_it_does_not_know() {
            let json = serde_json::json!({
                "scope": [], "slices": [], "exchanges": [], "jscout": [], "organizer": []
            });

            assert!(serde_json::from_value::<DemoSeed>(json).is_err());
        }
    }

    mod seed_database {
        use super::*;

        #[test]
        fn derives_the_host_from_the_url() {
            let (_dir, _database, entry) = seeded_login();

            assert_eq!(entry.host, "api.example.com");
        }

        #[test]
        fn derives_the_path_and_query_from_the_url() {
            let (_dir, _database, entry) = seeded_login();

            assert_eq!(entry.path, "/v1/login?next=%2Fhome");
        }

        #[test]
        fn reads_the_status_from_the_response_status_line() {
            let (_dir, _database, entry) = seeded_login();

            assert_eq!(entry.status, 201);
        }

        #[test]
        fn takes_the_mime_type_from_the_content_type_without_parameters() {
            let (_dir, _database, entry) = seeded_login();

            assert_eq!(entry.mime_type, "application/json");
        }

        #[test]
        fn falls_back_to_octet_stream_without_a_content_type() {
            let (_dir, mut database) = temp_database();
            let mut seed = seed();
            seed.exchanges[0].response = b"HTTP/1.1 204 No Content\r\n\r\n".to_vec();

            seed_database(&mut database, &seed).expect("seed demo data");

            assert_eq!(history(&database)[0].mime_type, "application/octet-stream");
        }

        #[test]
        fn stores_the_response_body_without_its_headers() {
            let (_dir, database, entry) = seeded_login();

            let body = database
                .body_store()
                .read_body(BodyKind::Response, &format!("{LOGIN_ID}-response"));

            assert_eq!(body.expect("read response body"), LOGIN_RESPONSE_BODY);
            assert_eq!(entry.length, LOGIN_RESPONSE_BODY.len());
        }

        #[test]
        fn stores_the_request_body_without_its_headers() {
            let (_dir, database, _entry) = seeded_login();

            let body = database.body_store().read_body(BodyKind::Request, LOGIN_ID);

            assert_eq!(body.expect("read request body"), br#"{"user":"alice"}"#);
        }

        #[test]
        fn keeps_the_timestamp_as_given() {
            let (_dir, _database, entry) = seeded_login();

            assert_eq!(entry.timestamp, "2026-01-15T09:30:00Z");
        }

        #[test]
        fn inserts_exchanges_in_the_given_order() {
            let (_dir, mut database) = temp_database();
            let mut seed = seed();
            let mut profile = login();
            profile.id = "demo-profile".into();
            profile.slice_names.clear();
            seed.exchanges.push(profile);

            seed_database(&mut database, &seed).expect("seed demo data");

            let mut entries = history(&database);
            entries.sort_by_key(|entry| entry.sequence);
            let ids: Vec<&str> = entries.iter().map(|entry| entry.id.as_str()).collect();
            assert_eq!(ids, [LOGIN_ID, "demo-profile"]);
        }

        #[test]
        fn tags_an_exchange_with_its_named_slices() {
            let (_dir, _database, entry) = seeded_login();

            assert_eq!(entry.tags, ["Auth"]);
        }

        #[test]
        fn adds_the_scope_entries() {
            let (_dir, database, _entry) = seeded_login();

            let scope = database.load_scope().expect("load scope");

            assert_eq!(scope.entries.len(), 1);
            assert_eq!(scope.entries[0].pattern, "example.com");
            assert!(scope.entries[0].include_subdomains);
        }

        #[test]
        fn stores_jscout_findings_for_the_scanned_exchange() {
            let (_dir, database, _entry) = seeded_login();

            let findings = database
                .jscout_list_findings(
                    None,
                    &JscoutFindingFilter {
                        limit: 10,
                        ..Default::default()
                    },
                )
                .expect("list findings");

            assert_eq!(findings.total, 1);
            assert_eq!(findings.items[0].request_id, LOGIN_ID);
            assert_eq!(findings.items[0].value, "AKIAIOSFODNN7EXAMPLE");
        }

        #[test]
        fn accepts_the_largest_allowed_message() {
            let (_dir, mut database) = temp_database();
            let mut seed = seed();
            seed.exchanges[0]
                .response
                .resize(MAX_DEMO_MESSAGE_BYTES, b'a');

            assert!(seed_database(&mut database, &seed).is_ok());
        }

        #[test]
        fn writes_nothing_when_the_seed_is_invalid() {
            let (_dir, mut database) = temp_database();
            let mut seed = seed();
            seed.jscout[0].request_id = "demo-missing".into();

            let result = seed_database(&mut database, &seed);

            assert!(result.is_err());
            assert!(history(&database).is_empty());
            assert!(database
                .load_scope()
                .expect("load scope")
                .entries
                .is_empty());
        }
    }

    mod validate {
        use super::*;

        #[test]
        fn accepts_an_empty_seed() {
            assert!(validate(&DemoSeed::default()).is_ok());
        }

        #[test]
        fn accepts_the_largest_allowed_number_of_exchanges() {
            let seed = DemoSeed {
                exchanges: (0..MAX_DEMO_EXCHANGES)
                    .map(|index| DemoExchange {
                        id: format!("demo-{index}"),
                        slice_names: Vec::new(),
                        ..login()
                    })
                    .collect(),
                ..Default::default()
            };

            assert!(validate(&seed).is_ok());
        }

        #[test]
        fn rejects_invalid_input() {
            type Break = fn(&mut DemoSeed);
            let cases: [(&str, Break); 20] = [
                ("more exchanges than the limit", |seed| {
                    seed.exchanges = (0..=MAX_DEMO_EXCHANGES)
                        .map(|index| DemoExchange {
                            id: format!("demo-{index}"),
                            ..login()
                        })
                        .collect();
                }),
                ("a request one byte over the limit", |seed| {
                    seed.exchanges[0]
                        .request
                        .resize(MAX_DEMO_MESSAGE_BYTES + 1, b'a');
                }),
                ("a response one byte over the limit", |seed| {
                    seed.exchanges[0]
                        .response
                        .resize(MAX_DEMO_MESSAGE_BYTES + 1, b'a');
                }),
                ("an empty id", |seed| seed.exchanges[0].id.clear()),
                ("an id longer than 100 characters", |seed| {
                    seed.exchanges[0].id = "a".repeat(101);
                }),
                ("an id that would escape the body directory", |seed| {
                    seed.exchanges[0].id = "../demo".into();
                }),
                ("an id used twice", |seed| {
                    seed.exchanges.push(login());
                }),
                ("a relative URL", |seed| {
                    seed.exchanges[0].url = "/v1/login".into();
                }),
                ("a URL that is not http or https", |seed| {
                    seed.exchanges[0].url = "ftp://api.example.com/v1/login".into();
                }),
                ("a method with a space", |seed| {
                    seed.exchanges[0].method = "GET /".into();
                }),
                ("a timestamp that is not RFC 3339", |seed| {
                    seed.exchanges[0].timestamp = "15 January 2026".into();
                }),
                ("a response without a status line", |seed| {
                    seed.exchanges[0].response = b"Content-Type: text/html\r\n\r\n".to_vec();
                }),
                ("a response with a status that is not a number", |seed| {
                    seed.exchanges[0].response = b"HTTP/1.1 OK\r\n\r\n".to_vec();
                }),
                ("a slice name that is not in the seed", |seed| {
                    seed.exchanges[0].slice_names = vec!["Admin".into()];
                }),
                ("a slice listed twice", |seed| {
                    seed.slices.push(auth_slice());
                }),
                ("JScout results for an unknown exchange", |seed| {
                    seed.jscout[0].request_id = "demo-missing".into();
                }),
                ("a finding kind the scanner does not define", |seed| {
                    seed.jscout[0].findings[0].kind = "password".into();
                }),
                ("a finding kind in the wrong case", |seed| {
                    seed.jscout[0].findings[0].kind = "RiskySink".into()
                }),
                ("a severity the scanner does not define", |seed| {
                    seed.jscout[0].findings[0].severity = "critical".into();
                }),
                ("a scope pattern that is not a valid regex", |seed| {
                    seed.scope[0].is_regex = true;
                    seed.scope[0].pattern = "(example".into();
                }),
            ];

            for (name, break_seed) in cases {
                let mut seed = seed();
                break_seed(&mut seed);

                assert!(validate(&seed).is_err(), "accepted {name}");
            }
        }

        #[test]
        fn accepts_every_finding_kind_the_scanner_reports() {
            for kind in [
                "endpoint",
                "parameter",
                "secret",
                "key",
                "form",
                "fileUpload",
                "sourceMap",
                "riskySink",
            ] {
                let mut seed = seed();
                seed.jscout[0].findings[0].kind = kind.into();

                assert!(validate(&seed).is_ok(), "rejected {kind}");
            }
        }
    }

    mod seed_working_copy {
        use super::*;

        #[test]
        fn marks_the_working_copy_as_a_demo_session() {
            let (dir, database) = temp_database();
            drop(database);

            seed_working_copy(dir.path(), &seed()).expect("seed working copy");

            assert!(dir.path().join(DEMO_MARKER).is_file());
        }
    }
}
