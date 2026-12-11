use std::{
    collections::HashMap,
    sync::{Mutex, OnceLock},
};

use http::{header, HeaderName, HeaderValue, Request, Response};
use regex::Regex;

use crate::state::MatchReplaceRule;

pub const MAX_REGEX_LEN: usize = 512;

static REGEX_CACHE: OnceLock<Mutex<HashMap<String, Regex>>> = OnceLock::new();

fn regex_cache() -> &'static Mutex<HashMap<String, Regex>> {
    REGEX_CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn cached_regex(pattern: &str) -> Option<Regex> {
    if pattern.len() > MAX_REGEX_LEN {
        tracing::warn!(
            target: "witness_lib::network::match_replace",
            pattern_len = pattern.len(),
            max_len = MAX_REGEX_LEN,
            "match/replace regex too long; skipping rule"
        );
        return None;
    }
    if let Ok(cache) = regex_cache().lock() {
        if let Some(regex) = cache.get(pattern) {
            return Some(regex.clone());
        }
    }
    let compiled = Regex::new(pattern).ok()?;
    if let Ok(mut cache) = regex_cache().lock() {
        if cache.len() < 512 {
            cache.insert(pattern.to_owned(), compiled.clone());
        }
    }
    Some(compiled)
}

pub fn apply_to_request(request: &mut Request<Vec<u8>>, rules: &[MatchReplaceRule]) {
    for rule in rules.iter().filter(|r| r.enabled) {
        let t = rule.effective_type();
        if !t.starts_with("request") {
            continue;
        }
        if rule.match_str.is_empty() {
            continue;
        }
        match t {
            "requestHost" => apply_request_host(request, rule),
            "requestHeader" => apply_request_header(request, rule),
            "requestBody" => apply_request_body(request, rule),
            "requestParamName" => apply_request_param_name(request, rule),
            "requestParamValue" => apply_request_param_value(request, rule),
            _ => {
                if t == "requestBody" {
                    apply_request_body(request, rule)
                }
            }
        }
    }
}

pub fn apply_to_response(response: &mut Response<Vec<u8>>, rules: &[MatchReplaceRule]) {
    for rule in rules.iter().filter(|r| r.enabled) {
        let t = rule.effective_type();
        if !t.starts_with("response") {
            continue;
        }
        if rule.match_str.is_empty() {
            continue;
        }
        match t {
            "responseHeader" => apply_response_header(response, rule),
            "responseBody" => apply_response_body(response, rule),
            "responseParamName" => apply_response_param_name(response, rule),
            "responseParamValue" => apply_response_param_value(response, rule),
            _ => {
                if t == "responseBody" {
                    apply_response_body(response, rule)
                }
            }
        }
    }
}

fn apply_match(haystack: &str, rule: &MatchReplaceRule) -> String {
    if rule.is_regex {
        match cached_regex(&rule.match_str) {
            Some(re) => re.replace_all(haystack, rule.replace.as_str()).into_owned(),
            None => haystack.to_owned(),
        }
    } else {
        haystack.replace(&rule.match_str, &rule.replace)
    }
}

fn is_chunked(headers: &http::HeaderMap) -> bool {
    headers
        .get(header::TRANSFER_ENCODING)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| {
            v.split(',')
                .any(|enc| enc.trim().eq_ignore_ascii_case("chunked"))
        })
}

fn apply_request_host(request: &mut Request<Vec<u8>>, rule: &MatchReplaceRule) {
    let uri_host = request.uri().authority().map(|a| a.host().to_string());
    let header_host = request
        .headers()
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .map(|s| s.split(':').next().unwrap_or(s).to_string());
    let current_host = uri_host.clone().or(header_host.clone());
    let Some(current_host) = current_host else {
        return;
    };
    let new_host = apply_match(&current_host, rule);
    if new_host == current_host {
        return;
    }
    if let Some(auth) = request.uri().authority().cloned() {
        let auth_str = auth.as_str().to_string();
        let new_auth_str = auth_str.replacen(&current_host, &new_host, 1);
        let uri_str = request.uri().to_string();
        let new_uri_str = uri_str.replacen(&auth_str, &new_auth_str, 1);
        if let Ok(new_uri) = new_uri_str.parse() {
            *request.uri_mut() = new_uri;
        }
    }
    if let Some(host_val) = request.headers().get(header::HOST).cloned() {
        if let Ok(val_str) = host_val.to_str() {
            let new_val = val_str.replace(&current_host, &new_host);
            let new_val2 = apply_match(val_str, rule);
            let final_val = if new_val != val_str {
                new_val
            } else {
                new_val2
            };
            if final_val != val_str {
                if let Ok(new_hv) = HeaderValue::from_str(&final_val) {
                    request.headers_mut().insert(header::HOST, new_hv);
                }
            }
        }
    }
}

fn apply_request_header(request: &mut Request<Vec<u8>>, rule: &MatchReplaceRule) {
    let headers = request.headers().clone();
    let mut new_headers = http::HeaderMap::new();
    let mut changed = false;
    for (name, value) in headers.iter() {
        let name_str = name.as_str();
        let new_name_str = apply_match(name_str, rule);
        let val_str = value.to_str().unwrap_or_default();
        let new_val_str = apply_match(val_str, rule);
        let name_changed = new_name_str != name_str;
        let val_changed = new_val_str != val_str;
        if name_changed || val_changed {
            changed = true;
        }
        let final_name = if name_changed {
            HeaderName::from_bytes(new_name_str.as_bytes()).unwrap_or_else(|_| name.clone())
        } else {
            name.clone()
        };
        let final_val = if val_changed {
            HeaderValue::from_str(&new_val_str).unwrap_or_else(|_| value.clone())
        } else {
            value.clone()
        };
        new_headers.append(final_name, final_val);
    }
    if changed {
        *request.headers_mut() = new_headers;
    }
}

fn apply_request_body(request: &mut Request<Vec<u8>>, rule: &MatchReplaceRule) {
    let Ok(body_str) = String::from_utf8(request.body().clone()) else {
        return;
    };
    let new_body_str = apply_match(&body_str, rule);
    if new_body_str != body_str {
        *request.body_mut() = new_body_str.into_bytes();
        if !is_chunked(request.headers()) {
            let len = request.body().len();
            if let Ok(val) = HeaderValue::from_str(&len.to_string()) {
                request.headers_mut().insert(header::CONTENT_LENGTH, val);
            }
        }
    }
}

fn apply_request_param_name(request: &mut Request<Vec<u8>>, rule: &MatchReplaceRule) {
    if let Some(query) = request.uri().query().map(|s| s.to_string()) {
        let mut pairs = parse_query(&query);
        let mut changed = false;
        for (name, _) in pairs.iter_mut() {
            let new_name = apply_match(name, rule);
            if new_name != *name {
                *name = new_name;
                changed = true;
            }
        }
        if changed {
            let new_query = build_query(&pairs);
            rebuild_request_query(request, &new_query);
        }
    }
    if is_form_urlencoded(request.headers()) {
        let body_str = String::from_utf8(request.body().clone()).unwrap_or_default();
        if body_str.contains('=') {
            let mut pairs = parse_query(&body_str);
            let mut changed = false;
            for (name, _) in pairs.iter_mut() {
                let new_name = apply_match(name, rule);
                if new_name != *name {
                    *name = new_name;
                    changed = true;
                }
            }
            if changed {
                let new_body = build_query(&pairs);
                *request.body_mut() = new_body.into_bytes();
                if !is_chunked(request.headers()) {
                    let len = request.body().len();
                    if let Ok(val) = HeaderValue::from_str(&len.to_string()) {
                        request.headers_mut().insert(header::CONTENT_LENGTH, val);
                    }
                }
            }
        }
    }
}

fn apply_request_param_value(request: &mut Request<Vec<u8>>, rule: &MatchReplaceRule) {
    if let Some(query) = request.uri().query().map(|s| s.to_string()) {
        let mut pairs = parse_query(&query);
        let mut changed = false;
        for (_, value) in pairs.iter_mut() {
            let new_val = apply_match(value, rule);
            if new_val != *value {
                *value = new_val;
                changed = true;
            }
        }
        if changed {
            let new_query = build_query(&pairs);
            rebuild_request_query(request, &new_query);
        }
    }
    if is_form_urlencoded(request.headers()) {
        let body_str = String::from_utf8(request.body().clone()).unwrap_or_default();
        if body_str.contains('=') {
            let mut pairs = parse_query(&body_str);
            let mut changed = false;
            for (_, value) in pairs.iter_mut() {
                let new_val = apply_match(value, rule);
                if new_val != *value {
                    *value = new_val;
                    changed = true;
                }
            }
            if changed {
                let new_body = build_query(&pairs);
                *request.body_mut() = new_body.into_bytes();
                if !is_chunked(request.headers()) {
                    let len = request.body().len();
                    if let Ok(val) = HeaderValue::from_str(&len.to_string()) {
                        request.headers_mut().insert(header::CONTENT_LENGTH, val);
                    }
                }
            }
        }
    }
}

fn apply_response_header(response: &mut Response<Vec<u8>>, rule: &MatchReplaceRule) {
    let headers = response.headers().clone();
    let mut new_headers = http::HeaderMap::new();
    let mut changed = false;
    for (name, value) in headers.iter() {
        let name_str = name.as_str();
        let new_name_str = apply_match(name_str, rule);
        let val_str = value.to_str().unwrap_or_default();
        let new_val_str = apply_match(val_str, rule);
        let name_changed = new_name_str != name_str;
        let val_changed = new_val_str != val_str;
        if name_changed || val_changed {
            changed = true;
        }
        let final_name = if name_changed {
            HeaderName::from_bytes(new_name_str.as_bytes()).unwrap_or_else(|_| name.clone())
        } else {
            name.clone()
        };
        let final_val = if val_changed {
            HeaderValue::from_str(&new_val_str).unwrap_or_else(|_| value.clone())
        } else {
            value.clone()
        };
        new_headers.append(final_name, final_val);
    }
    if changed {
        *response.headers_mut() = new_headers;
    }
}

fn apply_response_body(response: &mut Response<Vec<u8>>, rule: &MatchReplaceRule) {
    let Ok(body_str) = String::from_utf8(response.body().clone()) else {
        return;
    };
    let new_body_str = apply_match(&body_str, rule);
    if new_body_str != body_str {
        *response.body_mut() = new_body_str.into_bytes();
        if !is_chunked(response.headers()) {
            let len = response.body().len();
            if let Ok(val) = HeaderValue::from_str(&len.to_string()) {
                response.headers_mut().insert(header::CONTENT_LENGTH, val);
            }
        }
    }
}

fn apply_response_param_name(response: &mut Response<Vec<u8>>, rule: &MatchReplaceRule) {
    let body_str = String::from_utf8(response.body().clone()).unwrap_or_default();
    if !body_str.contains('=') {
        return;
    }
    let mut pairs = parse_query(&body_str);
    if pairs.is_empty() {
        return;
    }
    let mut changed = false;
    for (name, _) in pairs.iter_mut() {
        let new_name = apply_match(name, rule);
        if new_name != *name {
            *name = new_name;
            changed = true;
        }
    }
    if changed {
        let new_body = build_query(&pairs);
        *response.body_mut() = new_body.into_bytes();
        if !is_chunked(response.headers()) {
            let len = response.body().len();
            if let Ok(val) = HeaderValue::from_str(&len.to_string()) {
                response.headers_mut().insert(header::CONTENT_LENGTH, val);
            }
        }
    }
}

fn apply_response_param_value(response: &mut Response<Vec<u8>>, rule: &MatchReplaceRule) {
    let body_str = String::from_utf8(response.body().clone()).unwrap_or_default();
    if !body_str.contains('=') {
        return;
    }
    let mut pairs = parse_query(&body_str);
    if pairs.is_empty() {
        return;
    }
    let mut changed = false;
    for (_, value) in pairs.iter_mut() {
        let new_val = apply_match(value, rule);
        if new_val != *value {
            *value = new_val;
            changed = true;
        }
    }
    if changed {
        let new_body = build_query(&pairs);
        *response.body_mut() = new_body.into_bytes();
        if !is_chunked(response.headers()) {
            let len = response.body().len();
            if let Ok(val) = HeaderValue::from_str(&len.to_string()) {
                response.headers_mut().insert(header::CONTENT_LENGTH, val);
            }
        }
    }
}

fn parse_query(query: &str) -> Vec<(String, String)> {
    let mut pairs = Vec::new();
    for part in query.split('&') {
        if part.is_empty() {
            continue;
        }
        let (name, value) = part.split_once('=').unwrap_or((part, ""));
        let dec_name = percent_decode(&name.replace('+', " "));
        let dec_value = percent_decode(&value.replace('+', " "));
        pairs.push((dec_name, dec_value));
    }
    pairs
}

fn build_query(pairs: &[(String, String)]) -> String {
    pairs
        .iter()
        .map(|(k, v)| format!("{}={}", encode_param(k), encode_param(v)))
        .collect::<Vec<_>>()
        .join("&")
}

fn percent_decode(s: &str) -> String {
    percent_encoding::percent_decode_str(s)
        .decode_utf8_lossy()
        .into_owned()
}

fn encode_param(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        let c = b as char;
        if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '~') {
            out.push(c);
        } else if c == ' ' {
            out.push('+');
        } else {
            out.push_str(&format!("%{:02X}", b));
        }
    }
    out
}

fn is_form_urlencoded(headers: &http::HeaderMap) -> bool {
    headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| {
            v.to_ascii_lowercase()
                .contains("application/x-www-form-urlencoded")
        })
}

fn rebuild_request_query(request: &mut Request<Vec<u8>>, new_query: &str) {
    let uri = request.uri().clone();
    let path = uri.path().to_string();
    let authority = uri.authority().map(|a| a.as_str().to_string());
    let scheme = uri.scheme_str().map(|s| s.to_string());
    let mut new_uri_str = String::new();
    if let Some(s) = scheme {
        new_uri_str.push_str(&s);
        new_uri_str.push_str("://");
    }
    if let Some(auth) = authority {
        new_uri_str.push_str(&auth);
    }
    new_uri_str.push_str(&path);
    if !new_query.is_empty() {
        new_uri_str.push('?');
        new_uri_str.push_str(new_query);
    }
    if let Ok(new_uri) = new_uri_str.parse() {
        *request.uri_mut() = new_uri;
    } else {
        let mut fallback = path;
        if !new_query.is_empty() {
            fallback.push('?');
            fallback.push_str(new_query);
        }
        if let Ok(new_uri) = fallback.parse() {
            *request.uri_mut() = new_uri;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rule(rule_type: &str, match_str: &str, replace: &str) -> MatchReplaceRule {
        MatchReplaceRule {
            id: format!("{rule_type}-rule"),
            enabled: true,
            location: String::new(),
            rule_type: rule_type.into(),
            match_str: match_str.into(),
            replace: replace.into(),
            is_regex: false,
        }
    }

    fn regex_rule(rule_type: &str, pattern: &str, replace: &str) -> MatchReplaceRule {
        MatchReplaceRule {
            is_regex: true,
            ..rule(rule_type, pattern, replace)
        }
    }

    fn post(uri: &str, content_type: &str, body: &str) -> Request<Vec<u8>> {
        Request::post(uri)
            .header(header::HOST, "api.example.com")
            .header(header::CONTENT_TYPE, content_type)
            .header(header::CONTENT_LENGTH, body.len())
            .body(body.as_bytes().to_vec())
            .expect("build request")
    }

    fn get(uri: &str) -> Request<Vec<u8>> {
        Request::get(uri)
            .header(header::HOST, "api.example.com")
            .body(Vec::new())
            .expect("build request")
    }

    fn response(content_type: &str, body: &str) -> Response<Vec<u8>> {
        Response::builder()
            .header(header::CONTENT_TYPE, content_type)
            .header(header::CONTENT_LENGTH, body.len())
            .body(body.as_bytes().to_vec())
            .expect("build response")
    }

    fn body_text(body: &[u8]) -> &str {
        std::str::from_utf8(body).expect("UTF-8 body")
    }

    fn header_text<'a>(headers: &'a http::HeaderMap, name: &str) -> Option<&'a str> {
        headers.get(name).and_then(|value| value.to_str().ok())
    }

    mod apply_to_request {
        use super::*;

        #[test]
        fn replaces_every_literal_occurrence_in_the_body() {
            let mut request = post(
                "https://api.example.com/users",
                "application/json",
                r#"{"role":"user","requestedRole":"user"}"#,
            );

            apply_to_request(&mut request, &[rule("requestBody", "user", "admin")]);

            assert_eq!(
                body_text(request.body()),
                r#"{"role":"admin","requestedRole":"admin"}"#
            );
        }

        #[test]
        fn updates_content_length_after_changing_the_body() {
            let mut request = post(
                "https://api.example.com/users",
                "application/json",
                r#"{"role":"user"}"#,
            );

            apply_to_request(
                &mut request,
                &[rule("requestBody", "user", "administrator")],
            );

            assert_eq!(
                header_text(request.headers(), "content-length"),
                Some(request.body().len().to_string().as_str())
            );
        }

        #[test]
        fn leaves_content_length_unset_for_a_chunked_body() {
            let mut request = Request::post("https://api.example.com/users")
                .header(header::TRANSFER_ENCODING, "chunked")
                .body(br#"{"role":"user"}"#.to_vec())
                .expect("build request");

            apply_to_request(&mut request, &[rule("requestBody", "user", "admin")]);

            assert!(!request.headers().contains_key(header::CONTENT_LENGTH));
        }

        #[test]
        fn expands_capture_groups_in_a_regex_replacement() {
            let mut request = post(
                "https://api.example.com/orders",
                "application/json",
                r#"{"userId":1001}"#,
            );

            apply_to_request(
                &mut request,
                &[regex_rule(
                    "requestBody",
                    r#""userId":(\d+)"#,
                    r#""userId":"$1""#,
                )],
            );

            assert_eq!(body_text(request.body()), r#"{"userId":"1001"}"#);
        }

        #[test]
        fn ignores_a_rule_with_an_invalid_regex() {
            let mut request = post("https://api.example.com/users", "text/plain", "role=user");

            apply_to_request(
                &mut request,
                &[regex_rule("requestBody", "role=(", "role=admin")],
            );

            assert_eq!(body_text(request.body()), "role=user");
        }

        #[test]
        fn applies_a_regex_at_the_length_limit() {
            let pattern = format!("user{}", "a?".repeat((MAX_REGEX_LEN - 4) / 2));
            assert_eq!(pattern.len(), MAX_REGEX_LEN);
            let mut request = post("https://api.example.com/users", "text/plain", "role=user");

            apply_to_request(
                &mut request,
                &[regex_rule("requestBody", &pattern, "admin")],
            );

            assert_eq!(body_text(request.body()), "role=admin");
        }

        #[test]
        fn ignores_a_regex_longer_than_the_limit() {
            let pattern = format!("user{}", "a?".repeat((MAX_REGEX_LEN - 4) / 2 + 1));
            assert!(pattern.len() > MAX_REGEX_LEN);
            let mut request = post("https://api.example.com/users", "text/plain", "role=user");

            apply_to_request(
                &mut request,
                &[regex_rule("requestBody", &pattern, "admin")],
            );

            assert_eq!(body_text(request.body()), "role=user");
        }

        #[test]
        fn leaves_a_binary_body_untouched() {
            let binary = vec![0xff, 0xfe, b'u', b's', b'e', b'r'];
            let mut request = Request::post("https://api.example.com/upload")
                .body(binary.clone())
                .expect("build request");

            apply_to_request(&mut request, &[rule("requestBody", "user", "admin")]);

            assert_eq!(request.body(), &binary);
        }

        #[test]
        fn skips_disabled_rules() {
            let disabled = MatchReplaceRule {
                enabled: false,
                ..rule("requestBody", "user", "admin")
            };
            let mut request = post("https://api.example.com/users", "text/plain", "role=user");

            apply_to_request(&mut request, &[disabled]);

            assert_eq!(body_text(request.body()), "role=user");
        }

        #[test]
        fn skips_rules_with_an_empty_match() {
            let mut request = post("https://api.example.com/users", "text/plain", "role=user");

            apply_to_request(&mut request, &[rule("requestBody", "", "admin")]);

            assert_eq!(body_text(request.body()), "role=user");
        }

        #[test]
        fn skips_response_rules() {
            let mut request = post("https://api.example.com/users", "text/plain", "role=user");

            apply_to_request(&mut request, &[rule("responseBody", "user", "admin")]);

            assert_eq!(body_text(request.body()), "role=user");
        }

        #[test]
        fn treats_a_rule_without_a_type_as_a_request_body_rule() {
            let untyped = rule("", "user", "admin");
            let mut request = post("https://api.example.com/users", "text/plain", "role=user");

            apply_to_request(&mut request, &[untyped]);

            assert_eq!(body_text(request.body()), "role=admin");
        }

        #[test]
        fn applies_rules_in_order_to_the_output_of_earlier_rules() {
            let mut request = post("https://api.example.com/users", "text/plain", "role=guest");

            apply_to_request(
                &mut request,
                &[
                    rule("requestBody", "guest", "user"),
                    rule("requestBody", "user", "admin"),
                ],
            );

            assert_eq!(body_text(request.body()), "role=admin");
        }

        #[test]
        fn replaces_a_header_value() {
            let mut request = get("https://api.example.com/users");
            request.headers_mut().insert(
                header::AUTHORIZATION,
                HeaderValue::from_static("Bearer user-token"),
            );

            apply_to_request(
                &mut request,
                &[rule(
                    "requestHeader",
                    "Bearer user-token",
                    "Bearer admin-token",
                )],
            );

            assert_eq!(
                header_text(request.headers(), "authorization"),
                Some("Bearer admin-token")
            );
        }

        #[test]
        fn renames_a_header() {
            let mut request = get("https://api.example.com/users");
            request
                .headers_mut()
                .insert("x-forwarded-for", HeaderValue::from_static("192.0.2.1"));

            apply_to_request(
                &mut request,
                &[rule("requestHeader", "x-forwarded-for", "x-real-ip")],
            );

            assert!(!request.headers().contains_key("x-forwarded-for"));
            assert_eq!(
                header_text(request.headers(), "x-real-ip"),
                Some("192.0.2.1")
            );
        }

        #[test]
        fn redirects_the_request_to_another_host_keeping_the_port() {
            let mut request = Request::get("https://api.example.com:8443/users")
                .header(header::HOST, "api.example.com:8443")
                .body(Vec::new())
                .expect("build request");

            apply_to_request(
                &mut request,
                &[rule(
                    "requestHost",
                    "api.example.com",
                    "staging.example.com",
                )],
            );

            assert_eq!(
                request.uri().to_string(),
                "https://staging.example.com:8443/users"
            );
            assert_eq!(
                header_text(request.headers(), "host"),
                Some("staging.example.com:8443")
            );
        }

        #[test]
        fn renames_a_query_parameter() {
            let mut request = get("https://api.example.com/users?user_id=1001&page=2");

            apply_to_request(
                &mut request,
                &[rule("requestParamName", "user_id", "account_id")],
            );

            assert_eq!(request.uri().query(), Some("account_id=1001&page=2"));
        }

        #[test]
        fn matches_query_values_after_percent_decoding() {
            let mut request = get("https://api.example.com/search?q=new%20york&page=2");

            apply_to_request(
                &mut request,
                &[rule("requestParamValue", "new york", "los angeles")],
            );

            assert_eq!(request.uri().query(), Some("q=los+angeles&page=2"));
        }

        #[test]
        fn replaces_a_value_in_a_form_encoded_body() {
            let mut request = post(
                "https://api.example.com/login",
                "application/x-www-form-urlencoded",
                "username=alice&role=user",
            );

            apply_to_request(&mut request, &[rule("requestParamValue", "user", "admin")]);

            assert_eq!(body_text(request.body()), "username=alice&role=admin");
        }

        #[test]
        fn leaves_a_json_body_alone_for_parameter_rules() {
            let json = r#"{"role":"user"}"#;
            let mut request = post("https://api.example.com/users", "application/json", json);

            apply_to_request(&mut request, &[rule("requestParamValue", "user", "admin")]);

            assert_eq!(body_text(request.body()), json);
        }
    }

    mod apply_to_response {
        use super::*;

        #[test]
        fn replaces_body_text_matched_by_a_regex() {
            let mut response = response("application/json", r#"{"isAdmin": false}"#);

            apply_to_response(
                &mut response,
                &[regex_rule(
                    "responseBody",
                    r#""isAdmin":\s*false"#,
                    r#""isAdmin":true"#,
                )],
            );

            assert_eq!(body_text(response.body()), r#"{"isAdmin":true}"#);
        }

        #[test]
        fn updates_content_length_after_changing_the_body() {
            let mut response = response("application/json", r#"{"isAdmin":false}"#);

            apply_to_response(&mut response, &[rule("responseBody", "false", "true")]);

            assert_eq!(
                header_text(response.headers(), "content-length"),
                Some(response.body().len().to_string().as_str())
            );
        }

        #[test]
        fn rewrites_a_response_header_value() {
            let mut response = response("text/html", "<html></html>");
            response.headers_mut().insert(
                header::CONTENT_SECURITY_POLICY,
                HeaderValue::from_static("default-src 'self'"),
            );

            apply_to_response(
                &mut response,
                &[rule(
                    "responseHeader",
                    "default-src 'self'",
                    "default-src *",
                )],
            );

            assert_eq!(
                header_text(response.headers(), "content-security-policy"),
                Some("default-src *")
            );
        }

        #[test]
        fn replaces_a_parameter_value_in_a_form_encoded_body() {
            let mut response = response(
                "application/x-www-form-urlencoded",
                "access_token=expired&token_type=bearer",
            );

            apply_to_response(
                &mut response,
                &[rule("responseParamValue", "expired", "renewed")],
            );

            assert_eq!(
                body_text(response.body()),
                "access_token=renewed&token_type=bearer"
            );
        }

        #[test]
        fn treats_a_response_rule_without_a_type_as_a_response_body_rule() {
            let untyped = MatchReplaceRule {
                location: "response".into(),
                ..rule("", "user", "admin")
            };
            let mut response = response("application/json", r#"{"role":"user"}"#);

            apply_to_response(&mut response, &[untyped]);

            assert_eq!(body_text(response.body()), r#"{"role":"admin"}"#);
        }

        #[test]
        fn skips_request_rules() {
            let mut response = response("application/json", r#"{"role":"user"}"#);

            apply_to_response(&mut response, &[rule("requestBody", "user", "admin")]);

            assert_eq!(body_text(response.body()), r#"{"role":"user"}"#);
        }
    }
}
