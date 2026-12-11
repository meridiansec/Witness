use http::{HeaderMap, HeaderName};
use serde::{Deserialize, Serialize};

use crate::error::{Result, WitnessError};

const MAX_SLICES: i64 = 50;
const MAX_CLAUSES: usize = 24;
const MAX_NAME_LEN: usize = 64;
const MAX_HOST_LEN: usize = 253;
const MAX_METHODS: usize = 12;
const MAX_STATUS_CODES: usize = 32;
const MAX_SUBSTRING_LEN: usize = 512;
const MAX_HEADER_NAME_LEN: usize = 128;
const MAX_HEADER_VALUE_LEN: usize = 512;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SliceRecord {
    pub id: String,
    pub name: String,
    pub paused: bool,
    pub clauses: Vec<SliceClause>,
    pub created_at: String,
    pub match_count: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunnableSlice {
    pub id: String,
    pub clauses: Vec<SliceClause>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SliceClause {
    pub negated: bool,
    pub predicate: SlicePredicate,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum SlicePredicate {
    Host {
        value: String,
        mode: HostMode,
    },
    Method {
        methods: Vec<String>,
    },
    Status {
        #[serde(default)]
        codes: Vec<u16>,
        #[serde(default)]
        classes: Vec<u16>,
    },
    Substring {
        location: MessageLocation,
        value: String,
    },
    Header {
        location: HeaderSide,
        name: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        value: Option<String>,
    },
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum HostMode {
    Exact,
    Domain,
    Subdomain,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum MessageLocation {
    Request,
    Response,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum HeaderSide {
    Request,
    Response,
    Either,
}

pub struct SliceSubject<'a> {
    pub host: &'a str,
    pub method: &'a str,
    pub status: u16,
    pub request: &'a [u8],
    pub response: &'a [u8],
    pub request_headers: &'a HeaderMap,
    pub response_headers: &'a HeaderMap,
}

pub fn normalize_name(name: &str) -> Result<String> {
    let name = name.trim();
    if name.is_empty() {
        return Err(invalid("slice name is required"));
    }
    if name.chars().count() > MAX_NAME_LEN {
        return Err(invalid(format!(
            "slice name must be {MAX_NAME_LEN} characters or fewer"
        )));
    }
    if name.chars().any(|ch| ch.is_control()) {
        return Err(invalid("slice name cannot contain control characters"));
    }
    Ok(name.to_string())
}

pub fn normalize_clauses(clauses: Vec<SliceClause>) -> Result<Vec<SliceClause>> {
    if clauses.is_empty() {
        return Err(invalid("a slice needs at least one clause"));
    }
    if clauses.len() > MAX_CLAUSES {
        return Err(invalid(format!(
            "a slice can have at most {MAX_CLAUSES} clauses"
        )));
    }
    clauses.into_iter().map(normalize_clause).collect()
}

pub fn matches_clauses(clauses: &[SliceClause], subject: &SliceSubject<'_>) -> bool {
    if clauses.is_empty() {
        return false;
    }
    clauses.iter().all(|clause| clause_passes(clause, subject))
}

pub(crate) fn slice_limit() -> i64 {
    MAX_SLICES
}

fn normalize_clause(clause: SliceClause) -> Result<SliceClause> {
    let predicate = match clause.predicate {
        SlicePredicate::Host { value, mode } => SlicePredicate::Host {
            value: normalize_host_pattern(&value)?,
            mode,
        },
        SlicePredicate::Method { methods } => SlicePredicate::Method {
            methods: normalize_methods(&methods)?,
        },
        SlicePredicate::Status { codes, classes } => {
            let (codes, classes) = normalize_status(&codes, &classes)?;
            SlicePredicate::Status { codes, classes }
        }
        SlicePredicate::Substring { location, value } => SlicePredicate::Substring {
            location,
            value: normalize_substring(&value)?,
        },
        SlicePredicate::Header {
            location,
            name,
            value,
        } => SlicePredicate::Header {
            location,
            name: normalize_header_name(&name)?,
            value: normalize_header_value(value)?,
        },
    };
    Ok(SliceClause {
        negated: clause.negated,
        predicate,
    })
}

fn clause_passes(clause: &SliceClause, subject: &SliceSubject<'_>) -> bool {
    let matched = predicate_matches(&clause.predicate, subject);
    if clause.negated {
        !matched
    } else {
        matched
    }
}

fn predicate_matches(predicate: &SlicePredicate, subject: &SliceSubject<'_>) -> bool {
    match predicate {
        SlicePredicate::Host { value, mode } => host_matches(subject.host, value, *mode),
        SlicePredicate::Method { methods } => methods
            .iter()
            .any(|method| method.eq_ignore_ascii_case(subject.method)),
        SlicePredicate::Status { codes, classes } => {
            codes.contains(&subject.status) || classes.contains(&(subject.status / 100))
        }
        SlicePredicate::Substring { location, value } => {
            let haystack = match location {
                MessageLocation::Request => subject.request,
                MessageLocation::Response => subject.response,
            };
            contains_literal(haystack, value)
        }
        SlicePredicate::Header {
            location,
            name,
            value,
        } => header_side_matches(
            *location,
            name,
            value.as_deref(),
            subject.request_headers,
            subject.response_headers,
        ),
    }
}

fn host_matches(host: &str, pattern: &str, mode: HostMode) -> bool {
    let host = normalize_host_key(host);
    let pattern = normalize_host_key(pattern);
    if host.is_empty() || pattern.is_empty() {
        return false;
    }
    match mode {
        HostMode::Exact => host == pattern,
        HostMode::Domain => host == pattern || is_under(&host, &pattern),
        HostMode::Subdomain => is_under(&host, &pattern),
    }
}

fn is_under(host: &str, pattern: &str) -> bool {
    host.len() > pattern.len()
        && host.ends_with(pattern)
        && host.as_bytes().get(host.len() - pattern.len() - 1) == Some(&b'.')
}

fn normalize_host_pattern(value: &str) -> Result<String> {
    let host = normalize_host_key(value);
    if host.is_empty() {
        return Err(invalid("host clause needs a hostname"));
    }
    if host.len() > MAX_HOST_LEN {
        return Err(invalid(format!(
            "host must be {MAX_HOST_LEN} characters or fewer"
        )));
    }
    if host.contains('*') || host.contains('/') || host.contains(' ') {
        return Err(invalid(
            "host clauses match a hostname; use domain or subdomain mode instead of a wildcard",
        ));
    }
    Ok(host)
}

fn normalize_host_key(value: &str) -> String {
    let value = value.trim().trim_matches('.');
    let value = strip_port(value);
    value.to_ascii_lowercase()
}

fn strip_port(host: &str) -> String {
    let host = host.trim();
    if let Some(rest) = host.strip_prefix('[') {
        return rest.split(']').next().unwrap_or("").to_string();
    }
    match host.rsplit_once(':') {
        Some((name, port))
            if !name.is_empty()
                && !name.contains(':')
                && !port.is_empty()
                && port.bytes().all(|byte| byte.is_ascii_digit()) =>
        {
            name.to_string()
        }
        _ => host.to_string(),
    }
}

fn normalize_methods(methods: &[String]) -> Result<Vec<String>> {
    if methods.is_empty() {
        return Err(invalid("method clause needs at least one method"));
    }
    if methods.len() > MAX_METHODS {
        return Err(invalid(format!(
            "method clause accepts at most {MAX_METHODS} methods"
        )));
    }
    let mut normalized = Vec::new();
    for method in methods {
        let method = method.trim().to_ascii_uppercase();
        if method.is_empty()
            || method.len() > 20
            || !method.bytes().all(|byte| byte.is_ascii_alphanumeric())
        {
            return Err(invalid(format!("invalid HTTP method \"{method}\"")));
        }
        if !normalized.contains(&method) {
            normalized.push(method);
        }
    }
    if normalized.is_empty() {
        return Err(invalid("method clause needs at least one method"));
    }
    Ok(normalized)
}

fn normalize_status(codes: &[u16], classes: &[u16]) -> Result<(Vec<u16>, Vec<u16>)> {
    if codes.len() > MAX_STATUS_CODES {
        return Err(invalid(format!(
            "status clause accepts at most {MAX_STATUS_CODES} codes"
        )));
    }
    let mut codes_out = Vec::new();
    for code in codes {
        if !(100..600).contains(code) {
            return Err(invalid(format!("status code {code} is outside 100-599")));
        }
        if !codes_out.contains(code) {
            codes_out.push(*code);
        }
    }
    let mut classes_out = Vec::new();
    for class in classes {
        if !(1..=5).contains(class) {
            return Err(invalid(format!("status class {class} must be from 1 to 5")));
        }
        if !classes_out.contains(class) {
            classes_out.push(*class);
        }
    }
    if codes_out.is_empty() && classes_out.is_empty() {
        return Err(invalid("status clause needs a code or a class such as 2xx"));
    }
    Ok((codes_out, classes_out))
}

fn normalize_substring(value: &str) -> Result<String> {
    if value.is_empty() {
        return Err(invalid("substring clause cannot be empty"));
    }
    if value.chars().count() > MAX_SUBSTRING_LEN {
        return Err(invalid(format!(
            "substring must be {MAX_SUBSTRING_LEN} characters or fewer"
        )));
    }
    Ok(value.to_string())
}

fn normalize_header_name(name: &str) -> Result<String> {
    let name = name.trim();
    if name.is_empty() {
        return Err(invalid("header clause needs a header name"));
    }
    if name.len() > MAX_HEADER_NAME_LEN {
        return Err(invalid(format!(
            "header name must be {MAX_HEADER_NAME_LEN} characters or fewer"
        )));
    }
    HeaderName::from_bytes(name.as_bytes())
        .map_err(|_| invalid(format!("invalid header name \"{name}\"")))?;
    Ok(name.to_string())
}

fn normalize_header_value(value: Option<String>) -> Result<Option<String>> {
    let Some(value) = value else {
        return Ok(None);
    };
    if value.is_empty() {
        return Ok(None);
    }
    if value.chars().count() > MAX_HEADER_VALUE_LEN {
        return Err(invalid(format!(
            "header value must be {MAX_HEADER_VALUE_LEN} characters or fewer"
        )));
    }
    if value
        .as_bytes()
        .iter()
        .any(|byte| matches!(byte, b'\0' | b'\r' | b'\n'))
    {
        return Err(invalid("header value cannot contain control characters"));
    }
    Ok(Some(value))
}

fn header_side_matches(
    location: HeaderSide,
    name: &str,
    expected: Option<&str>,
    request_headers: &HeaderMap,
    response_headers: &HeaderMap,
) -> bool {
    match location {
        HeaderSide::Request => header_matches(request_headers, name, expected),
        HeaderSide::Response => header_matches(response_headers, name, expected),
        HeaderSide::Either => {
            header_matches(request_headers, name, expected)
                || header_matches(response_headers, name, expected)
        }
    }
}

fn header_matches(headers: &HeaderMap, name: &str, expected: Option<&str>) -> bool {
    let Ok(name) = HeaderName::from_bytes(name.as_bytes()) else {
        return false;
    };
    let Some(expected) = expected else {
        return headers.contains_key(&name);
    };
    headers
        .get_all(&name)
        .iter()
        .any(|value| value.as_bytes() == expected.as_bytes())
}

fn contains_literal(haystack: &[u8], needle: &str) -> bool {
    let needle = needle.as_bytes();
    if needle.is_empty() || needle.len() > haystack.len() {
        return false;
    }
    haystack
        .windows(needle.len())
        .any(|window| window == needle)
}

fn invalid(message: impl Into<String>) -> WitnessError {
    WitnessError::Project(message.into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use http::HeaderValue;

    struct Exchange {
        host: &'static str,
        method: &'static str,
        status: u16,
        request: &'static [u8],
        response: &'static [u8],
        request_headers: HeaderMap,
        response_headers: HeaderMap,
    }

    impl Exchange {
        fn subject(&self) -> SliceSubject<'_> {
            SliceSubject {
                host: self.host,
                method: self.method,
                status: self.status,
                request: self.request,
                response: self.response,
                request_headers: &self.request_headers,
                response_headers: &self.response_headers,
            }
        }
    }

    fn headers(pairs: &[(&'static str, &'static str)]) -> HeaderMap {
        let mut map = HeaderMap::new();
        for (name, value) in pairs {
            map.append(
                HeaderName::from_static(name),
                HeaderValue::from_static(value),
            );
        }
        map
    }

    fn exchange() -> Exchange {
        Exchange {
            host: "api.example.com",
            method: "GET",
            status: 200,
            request: b"GET /v1/accounts HTTP/1.1\r\nHost: api.example.com\r\nAuthorization: Bearer access-token\r\n\r\n",
            response: b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n\r\n{\"accounts\":[]}",
            request_headers: headers(&[
                ("host", "api.example.com"),
                ("authorization", "Bearer access-token"),
            ]),
            response_headers: headers(&[
                ("content-type", "application/json"),
                ("set-cookie", "theme=dark"),
                ("set-cookie", "session=abc123"),
            ]),
        }
    }

    fn clause(predicate: SlicePredicate) -> SliceClause {
        SliceClause {
            negated: false,
            predicate,
        }
    }

    fn host(value: &str, mode: HostMode) -> SlicePredicate {
        SlicePredicate::Host {
            value: value.into(),
            mode,
        }
    }

    fn methods(methods: &[&str]) -> SlicePredicate {
        SlicePredicate::Method {
            methods: methods.iter().map(|method| method.to_string()).collect(),
        }
    }

    fn status(codes: &[u16], classes: &[u16]) -> SlicePredicate {
        SlicePredicate::Status {
            codes: codes.to_vec(),
            classes: classes.to_vec(),
        }
    }

    fn substring(location: MessageLocation, value: &str) -> SlicePredicate {
        SlicePredicate::Substring {
            location,
            value: value.into(),
        }
    }

    fn header(location: HeaderSide, name: &str, value: Option<&str>) -> SlicePredicate {
        SlicePredicate::Header {
            location,
            name: name.into(),
            value: value.map(str::to_owned),
        }
    }

    fn normalized(predicate: SlicePredicate) -> Result<SlicePredicate> {
        normalize_clauses(vec![clause(predicate)]).map(|mut clauses| clauses.remove(0).predicate)
    }

    fn matches(clauses: Vec<SliceClause>, exchange: &Exchange) -> bool {
        let clauses = normalize_clauses(clauses).expect("valid clauses");
        matches_clauses(&clauses, &exchange.subject())
    }

    mod normalize_name {
        use super::*;

        #[test]
        fn trims_surrounding_whitespace() {
            assert_eq!(normalize_name("  Checkout flow ").unwrap(), "Checkout flow");
        }

        #[test]
        fn rejects_a_blank_name() {
            assert!(normalize_name(" \t ").is_err());
        }

        #[test]
        fn limits_the_name_length_in_characters() {
            let cases = [
                ("ASCII at the limit", "a".repeat(MAX_NAME_LEN), true),
                (
                    "ASCII one past the limit",
                    "a".repeat(MAX_NAME_LEN + 1),
                    false,
                ),
                ("multi-byte at the limit", "é".repeat(MAX_NAME_LEN), true),
            ];

            for (name, value, accepted) in cases {
                assert_eq!(normalize_name(&value).is_ok(), accepted, "{name}");
            }
        }

        #[test]
        fn rejects_control_characters() {
            assert!(normalize_name("Checkout\nflow").is_err());
        }
    }

    mod normalize_clauses {
        use super::*;

        #[test]
        fn rejects_an_empty_clause_list() {
            assert!(normalize_clauses(Vec::new()).is_err());
        }

        #[test]
        fn limits_the_number_of_clauses() {
            let clauses = |count| vec![clause(host("example.com", HostMode::Domain)); count];

            assert!(normalize_clauses(clauses(MAX_CLAUSES)).is_ok());
            assert!(normalize_clauses(clauses(MAX_CLAUSES + 1)).is_err());
        }

        #[test]
        fn reduces_a_host_pattern_to_a_lowercase_hostname() {
            let cases = [
                ("mixed case", "API.Example.com"),
                ("with port", "api.example.com:8443"),
                ("trailing dot", "api.example.com."),
            ];

            for (name, value) in cases {
                let predicate = normalized(host(value, HostMode::Exact)).unwrap();

                assert_eq!(
                    predicate,
                    host("api.example.com", HostMode::Exact),
                    "{name}"
                );
            }
        }

        #[test]
        fn strips_the_brackets_and_port_from_an_ipv6_host() {
            let predicate = normalized(host("[2001:db8::1]:8443", HostMode::Exact)).unwrap();

            assert_eq!(predicate, host("2001:db8::1", HostMode::Exact));
        }

        #[test]
        fn rejects_a_host_pattern_that_is_not_a_hostname() {
            let too_long = format!("{}.example.com", "a".repeat(MAX_HOST_LEN));
            let cases = [
                ("blank", "  "),
                ("wildcard", "*.example.com"),
                ("with path", "example.com/admin"),
                ("with space", "api example.com"),
                ("too long", too_long.as_str()),
            ];

            for (name, value) in cases {
                assert!(normalized(host(value, HostMode::Domain)).is_err(), "{name}");
            }
        }

        #[test]
        fn uppercases_and_deduplicates_methods() {
            let predicate = normalized(methods(&["get", " GET ", "post"])).unwrap();

            assert_eq!(predicate, methods(&["GET", "POST"]));
        }

        #[test]
        fn rejects_an_invalid_method_list() {
            let too_many = vec!["GET"; MAX_METHODS + 1];
            let cases: [(&str, &[&str]); 4] = [
                ("no methods", &[]),
                ("blank method", &[" "]),
                ("method with a space", &["GE T"]),
                ("too many methods", &too_many),
            ];

            for (name, list) in cases {
                assert!(normalized(methods(list)).is_err(), "{name}");
            }
        }

        #[test]
        fn accepts_every_valid_status_code_and_class() {
            let predicate = normalized(status(&[100, 599], &[1, 5]));

            assert_eq!(predicate.unwrap(), status(&[100, 599], &[1, 5]));
        }

        #[test]
        fn rejects_an_invalid_status_filter() {
            let too_many: Vec<u16> = (200..200 + MAX_STATUS_CODES as u16 + 1).collect();
            let cases: [(&str, &[u16], &[u16]); 6] = [
                ("nothing to match", &[], &[]),
                ("code below 100", &[99], &[]),
                ("code above 599", &[600], &[]),
                ("class 0", &[], &[0]),
                ("class 6", &[], &[6]),
                ("too many codes", &too_many, &[]),
            ];

            for (name, codes, classes) in cases {
                assert!(normalized(status(codes, classes)).is_err(), "{name}");
            }
        }

        #[test]
        fn limits_the_substring_length_in_characters() {
            let cases = [
                ("empty", String::new(), false),
                ("at the limit", "é".repeat(MAX_SUBSTRING_LEN), true),
                (
                    "one past the limit",
                    "é".repeat(MAX_SUBSTRING_LEN + 1),
                    false,
                ),
            ];

            for (name, value, accepted) in cases {
                let result = normalized(substring(MessageLocation::Response, &value));

                assert_eq!(result.is_ok(), accepted, "{name}");
            }
        }

        #[test]
        fn treats_an_empty_header_value_as_a_presence_check() {
            let predicate = normalized(header(HeaderSide::Request, "Authorization", Some("")));

            assert_eq!(
                predicate.unwrap(),
                header(HeaderSide::Request, "Authorization", None)
            );
        }

        #[test]
        fn rejects_an_invalid_header_clause() {
            let long_name = "x".repeat(MAX_HEADER_NAME_LEN + 1);
            let long_value = "v".repeat(MAX_HEADER_VALUE_LEN + 1);
            let cases = [
                ("blank name", " ", None),
                ("name with a space", "X Forwarded For", None),
                ("name too long", long_name.as_str(), None),
                (
                    "value with CRLF",
                    "X-Forwarded-For",
                    Some("192.0.2.1\r\nX-Admin: 1"),
                ),
                (
                    "value too long",
                    "X-Forwarded-For",
                    Some(long_value.as_str()),
                ),
            ];

            for (name, header_name, value) in cases {
                assert!(
                    normalized(header(HeaderSide::Request, header_name, value)).is_err(),
                    "{name}"
                );
            }
        }
    }

    mod matches_clauses {
        use super::*;

        #[test]
        fn host_modes_match_on_label_boundaries() {
            let cases = [
                (HostMode::Exact, "example.com", true),
                (HostMode::Exact, "api.example.com", false),
                (HostMode::Domain, "example.com", true),
                (HostMode::Domain, "api.example.com", true),
                (HostMode::Domain, "notexample.com", false),
                (HostMode::Subdomain, "example.com", false),
                (HostMode::Subdomain, "api.example.com", true),
                (HostMode::Subdomain, "api.notexample.com", false),
            ];

            for (mode, observed, expected) in cases {
                let exchange = Exchange {
                    host: observed,
                    ..exchange()
                };

                assert_eq!(
                    matches(vec![clause(host("example.com", mode))], &exchange),
                    expected,
                    "{mode:?} example.com against {observed}"
                );
            }
        }

        #[test]
        fn ignores_the_case_and_port_of_the_observed_host() {
            let exchange = Exchange {
                host: "API.Example.com:8443",
                ..exchange()
            };

            let matched = matches(
                vec![clause(host("api.example.com", HostMode::Exact))],
                &exchange,
            );

            assert!(matched);
        }

        #[test]
        fn matches_methods_regardless_of_case() {
            let exchange = Exchange {
                method: "get",
                ..exchange()
            };

            assert!(matches(vec![clause(methods(&["GET"]))], &exchange));
        }

        #[test]
        fn matches_a_listed_status_code_or_class() {
            let cases: [(&str, &[u16], &[u16], u16, bool); 4] = [
                ("listed code", &[404], &[], 404, true),
                ("unlisted code", &[404], &[], 403, false),
                ("code in a listed class", &[], &[4], 403, true),
                ("code outside the listed class", &[], &[2], 404, false),
            ];

            for (name, codes, classes, observed, expected) in cases {
                let exchange = Exchange {
                    status: observed,
                    ..exchange()
                };

                assert_eq!(
                    matches(vec![clause(status(codes, classes))], &exchange),
                    expected,
                    "{name}"
                );
            }
        }

        #[test]
        fn substring_matching_is_case_sensitive() {
            let clauses = vec![clause(substring(MessageLocation::Response, "ACCOUNTS"))];

            assert!(!matches(clauses, &exchange()));
        }

        #[test]
        fn substring_searches_only_the_chosen_message() {
            let clauses = vec![clause(substring(MessageLocation::Request, "accounts\":[]"))];

            assert!(!matches(clauses, &exchange()));
        }

        #[test]
        fn header_names_match_regardless_of_case() {
            let clauses = vec![clause(header(HeaderSide::Request, "AUTHORIZATION", None))];

            assert!(matches(clauses, &exchange()));
        }

        #[test]
        fn header_values_must_match_exactly() {
            let clauses = vec![clause(header(
                HeaderSide::Request,
                "Authorization",
                Some("Bearer"),
            ))];

            assert!(!matches(clauses, &exchange()));
        }

        #[test]
        fn matches_any_value_of_a_repeated_header() {
            let clauses = vec![clause(header(
                HeaderSide::Response,
                "Set-Cookie",
                Some("session=abc123"),
            ))];

            assert!(matches(clauses, &exchange()));
        }

        #[test]
        fn header_side_limits_which_message_is_checked() {
            let cases = [
                (HeaderSide::Request, false),
                (HeaderSide::Response, true),
                (HeaderSide::Either, true),
            ];

            for (side, expected) in cases {
                let clauses = vec![clause(header(side, "Content-Type", None))];

                assert_eq!(matches(clauses, &exchange()), expected, "{side:?}");
            }
        }

        #[test]
        fn a_negated_clause_matches_when_its_predicate_does_not() {
            let clauses = vec![SliceClause {
                negated: true,
                predicate: methods(&["OPTIONS"]),
            }];

            assert!(matches(clauses, &exchange()));
        }

        #[test]
        fn every_clause_must_match() {
            let clauses = vec![
                clause(host("example.com", HostMode::Domain)),
                clause(methods(&["POST"])),
            ];

            assert!(!matches(clauses, &exchange()));
        }

        #[test]
        fn an_empty_clause_list_matches_nothing() {
            assert!(!matches_clauses(&[], &exchange().subject()));
        }
    }
}
