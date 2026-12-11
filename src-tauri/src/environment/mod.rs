use std::collections::HashMap;
use std::sync::OnceLock;

use ::http::Request;
use regex::{Captures, Regex};
use serde::{Deserialize, Serialize};

use crate::http::{parse_request, serialize_request};

const MAX_PLACEHOLDER_PASSES: usize = 5;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum EnvironmentKind {
    Host,
    Header,
    Cookie,
    JsonField,
    QueryParam,
    FormField,
    Placeholder,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EnvironmentVariable {
    pub id: String,
    pub kind: EnvironmentKind,
    pub key: String,
    pub value: String,
    #[serde(default = "default_enabled")]
    pub enabled: bool,
}

fn default_enabled() -> bool {
    true
}

pub fn check(variables: &[EnvironmentVariable]) -> Result<(), String> {
    let active: Vec<&EnvironmentVariable> = variables.iter().filter(|v| v.enabled).collect();
    check_refs(&active)
}

pub fn apply_to_raw(raw: &[u8], variables: &[EnvironmentVariable]) -> Result<Vec<u8>, String> {
    let active: Vec<&EnvironmentVariable> = variables.iter().filter(|v| v.enabled).collect();
    if active.is_empty() {
        return Ok(raw.to_vec());
    }
    check_refs(&active)?;

    let placeholders: Vec<(&str, &str)> = active
        .iter()
        .filter(|v| v.kind == EnvironmentKind::Placeholder)
        .map(|v| (v.key.as_str(), v.value.as_str()))
        .collect();
    let raw = if placeholders.is_empty() {
        raw.to_vec()
    } else {
        resolve_placeholder_bytes(raw, &placeholders)
    };

    let (header_end, separator_length) = find_header_separator(&raw);
    let header_text = String::from_utf8_lossy(&raw[..header_end]).into_owned();
    let line_ending = if header_text.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    };
    let mut lines = split_lines(&header_text);
    let mut body: Vec<u8> = raw[header_end + separator_length..].to_vec();

    for variable in &active {
        match variable.kind {
            EnvironmentKind::Host => {
                lines[0] = update_absolute_target(&lines[0], &variable.value);
                set_header(&mut lines, "Host", &variable.value)?;
            }
            EnvironmentKind::Header => set_header(&mut lines, &variable.key, &variable.value)?,
            EnvironmentKind::Cookie => set_cookie(&mut lines, &variable.key, &variable.value)?,
            EnvironmentKind::QueryParam => {
                lines[0] = set_query_param(&lines[0], &variable.key, &variable.value)?;
            }
            EnvironmentKind::FormField
            | EnvironmentKind::JsonField
            | EnvironmentKind::Placeholder => {}
        }
    }

    let form: Vec<&&EnvironmentVariable> = active
        .iter()
        .filter(|v| v.kind == EnvironmentKind::FormField)
        .collect();
    if !form.is_empty() {
        if active.iter().any(|v| v.kind == EnvironmentKind::JsonField) {
            return Err(
                "Form field and JSON field variables cannot be applied to the same request".into(),
            );
        }
        let content_type = lines
            .iter()
            .find(|line| content_type_line().is_match(line))
            .cloned()
            .unwrap_or_default();
        if multipart_or_json().is_match(&content_type) {
            return Err(
                "Form field variables need an application/x-www-form-urlencoded body".into(),
            );
        }
        let transfer_encoding = find_transfer_encoding(&lines);
        if chunked_word().is_match(&transfer_encoding) {
            return Err("Form field variables cannot be applied to a chunked request body".into());
        }
        let mut form_body = String::from_utf8_lossy(&body).into_owned();
        for variable in &form {
            form_body = set_url_encoded_pair(&form_body, &variable.key, &variable.value);
        }
        body = form_body.into_bytes();
    }

    let json: Vec<&&EnvironmentVariable> = active
        .iter()
        .filter(|v| v.kind == EnvironmentKind::JsonField)
        .collect();
    if !json.is_empty() {
        if body.is_empty() {
            return Err("JSON environment fields require a JSON request body".into());
        }
        let transfer_encoding = find_transfer_encoding(&lines);
        if chunked_word().is_match(&transfer_encoding) {
            return Err(
                "JSON environment values cannot be applied to a chunked request body".into(),
            );
        }
        let body_text = String::from_utf8_lossy(&body).into_owned();
        let mut parsed: OrderedJson = serde_json::from_str(&body_text)
            .map_err(|error| format!("Cannot apply JSON environment values: {error}"))?;
        let OrderedJson::Object(root) = &mut parsed else {
            return Err("JSON environment fields require an object request body".into());
        };
        for variable in &json {
            set_json_path(root, &variable.key, parse_json_value(&variable.value))?;
        }
        body = serde_json::to_vec(&parsed).map_err(|error| error.to_string())?;
    }

    let headers = lines.join(line_ending);
    let separator: Vec<u8> = match separator_length {
        4 => b"\r\n\r\n".to_vec(),
        2 => b"\n\n".to_vec(),
        _ if !body.is_empty() => format!("{line_ending}{line_ending}").into_bytes(),
        _ => Vec::new(),
    };
    let mut combined = Vec::with_capacity(headers.len() + separator.len() + body.len());
    combined.extend_from_slice(headers.as_bytes());
    combined.extend_from_slice(&separator);
    combined.extend_from_slice(&body);
    Ok(combined)
}

pub fn apply_to_request(
    request: &Request<Vec<u8>>,
    variables: &[EnvironmentVariable],
) -> Result<Request<Vec<u8>>, String> {
    let raw = serialize_request(request);
    let rewritten = apply_to_raw(&raw, variables)?;
    let synchronized = synchronize_content_length(&rewritten);
    match parse_request(&synchronized).map_err(|error| error.to_string())? {
        Some((request, _)) => Ok(request),
        None => Err("the rewritten request is incomplete".into()),
    }
}

fn check_refs(active: &[&EnvironmentVariable]) -> Result<(), String> {
    for variable in active {
        validate_variable(variable)?;
    }
    for left in 0..active.len() {
        for right in (left + 1)..active.len() {
            if variables_conflict(active[left], active[right]) {
                return Err(format!(
                    "{} and {} have conflicting values. Select only one.",
                    display_target(active[left]),
                    display_target(active[right]),
                ));
            }
        }
    }
    Ok(())
}

fn validate_variable(variable: &EnvironmentVariable) -> Result<(), String> {
    if variable.id.is_empty() {
        return Err("An active Replay environment variable has an invalid type or ID".into());
    }
    match variable.kind {
        EnvironmentKind::Host => {
            let value = variable.value.trim();
            if variable.key != "Host"
                || value.is_empty()
                || variable
                    .value
                    .contains(|c: char| c.is_whitespace() || matches!(c, '/' | '?' | '#' | '\0'))
            {
                return Err("A Host environment variable needs a valid host name".into());
            }
        }
        EnvironmentKind::Header | EnvironmentKind::Cookie => {
            if variable.key.is_empty() || !is_token(&variable.key) {
                return Err(format!(
                    "{} environment keys must be valid token names",
                    if variable.kind == EnvironmentKind::Header {
                        "Header"
                    } else {
                        "Cookie"
                    },
                ));
            }
            if variable.value.contains(['\r', '\n', '\0']) {
                return Err(
                    "Header and cookie environment values cannot contain line breaks".into(),
                );
            }
        }
        EnvironmentKind::QueryParam | EnvironmentKind::FormField => {
            if variable.key.trim().is_empty()
                || variable.key.contains(['\r', '\n', '\0', '&', '=', '#'])
            {
                return Err("Query parameter and form field names cannot be empty or contain &, =, # or line breaks".into());
            }
            if variable.value.contains(['\r', '\n', '\0']) {
                return Err(
                    "Query parameter and form field values cannot contain line breaks".into(),
                );
            }
        }
        EnvironmentKind::JsonField => {
            if json_path(&variable.key).is_empty() {
                return Err(
                    "JSON field keys must be a field name, dotted path, or JSON Pointer".into(),
                );
            }
        }
        EnvironmentKind::Placeholder => {
            if !is_placeholder_name(&variable.key) {
                return Err(
                    "Placeholder names must be identifiers such as baseUrl or user.email".into(),
                );
            }
        }
    }
    Ok(())
}

fn display_target(variable: &EnvironmentVariable) -> String {
    let key = if variable.key.is_empty() {
        "(empty key)"
    } else {
        variable.key.as_str()
    };
    match variable.kind {
        EnvironmentKind::Host => "Host".into(),
        EnvironmentKind::Header => format!("Header {key}"),
        EnvironmentKind::Cookie => format!("Cookie {key}"),
        EnvironmentKind::QueryParam => format!("Query parameter {key}"),
        EnvironmentKind::FormField => format!("Form field {key}"),
        EnvironmentKind::JsonField => format!("JSON field {key}"),
        EnvironmentKind::Placeholder => format!("Placeholder {{{{{}}}}}", variable.key),
    }
}

fn variables_conflict(left: &EnvironmentVariable, right: &EnvironmentVariable) -> bool {
    if left.kind == EnvironmentKind::JsonField && right.kind == EnvironmentKind::JsonField {
        let left_path = json_path(&left.key);
        let right_path = json_path(&right.key);
        return !left_path.is_empty()
            && !right_path.is_empty()
            && overlapping_paths(&left_path, &right_path)
            && (left_path.len() != right_path.len() || left.value != right.value);
    }
    if left.kind == EnvironmentKind::Host
        && right.kind == EnvironmentKind::Header
        && same_header("Host", &right.key)
    {
        return left.value != right.value;
    }
    if right.kind == EnvironmentKind::Host
        && left.kind == EnvironmentKind::Header
        && same_header("Host", &left.key)
    {
        return right.value != left.value;
    }
    if (left.kind == EnvironmentKind::Cookie
        && right.kind == EnvironmentKind::Header
        && same_header("Cookie", &right.key))
        || (right.kind == EnvironmentKind::Cookie
            && left.kind == EnvironmentKind::Header
            && same_header("Cookie", &left.key))
    {
        return true;
    }

    let same_target = left.kind == right.kind
        && (left.kind == EnvironmentKind::Host
            || (left.kind == EnvironmentKind::Header && same_header(&left.key, &right.key))
            || (matches!(
                left.kind,
                EnvironmentKind::Cookie | EnvironmentKind::QueryParam | EnvironmentKind::FormField
            ) && left.key == right.key)
            || (left.kind == EnvironmentKind::Placeholder
                && left.key.eq_ignore_ascii_case(&right.key)));
    same_target && left.value != right.value
}

fn same_header(left: &str, right: &str) -> bool {
    left.trim().to_lowercase() == right.trim().to_lowercase()
}

fn overlapping_paths(left: &[String], right: &[String]) -> bool {
    let length = left.len().min(right.len());
    left[..length] == right[..length]
}

fn json_path(key: &str) -> Vec<String> {
    let trimmed = key.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    let parts: Vec<String> = if let Some(pointer) = trimmed.strip_prefix('/') {
        pointer
            .split('/')
            .map(|part| part.replace("~1", "/").replace("~0", "~"))
            .collect()
    } else {
        trimmed.split('.').map(str::to_owned).collect()
    };
    if parts.iter().any(String::is_empty) {
        return Vec::new();
    }
    parts
}

fn is_token(value: &str) -> bool {
    !value.is_empty()
        && value
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "!#$%&'*+.^_`|~-".contains(c))
}

fn is_placeholder_name(value: &str) -> bool {
    let mut chars = value.chars();
    match chars.next() {
        Some(first) if first.is_ascii_alphabetic() || first == '_' => {}
        _ => return false,
    }
    chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-'))
}

fn find_header_separator(raw: &[u8]) -> (usize, usize) {
    for index in 0..raw.len().saturating_sub(1) {
        if raw.get(index) == Some(&13)
            && raw.get(index + 1) == Some(&10)
            && raw.get(index + 2) == Some(&13)
            && raw.get(index + 3) == Some(&10)
        {
            return (index, 4);
        }
        if raw[index] == 10 && raw[index + 1] == 10 {
            return (index, 2);
        }
    }
    (raw.len(), 0)
}

fn split_lines(text: &str) -> Vec<String> {
    let bytes = text.as_bytes();
    let mut lines = Vec::new();
    let mut start = 0;
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'\r' && bytes.get(index + 1) == Some(&b'\n') {
            lines.push(text[start..index].to_owned());
            index += 2;
            start = index;
        } else if bytes[index] == b'\n' || bytes[index] == b'\r' {
            lines.push(text[start..index].to_owned());
            index += 1;
            start = index;
        } else {
            index += 1;
        }
    }
    lines.push(text[start..].to_owned());
    lines
}

fn request_line_pattern() -> &'static Regex {
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    PATTERN.get_or_init(|| {
        Regex::new(r"^(\S+)(\s+)(\S+)(\s+)(\S+)(.*)$").expect("request line pattern")
    })
}

fn scheme_authority_pattern() -> &'static Regex {
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    PATTERN.get_or_init(|| Regex::new(r"(?i)^(https?://)[^/?#]+").expect("scheme pattern"))
}

fn content_type_line() -> &'static Regex {
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    PATTERN.get_or_init(|| Regex::new(r"(?i)^\s*content-type\s*:").expect("content-type pattern"))
}

fn transfer_encoding_line() -> &'static Regex {
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    PATTERN.get_or_init(|| {
        Regex::new(r"(?i)^\s*transfer-encoding\s*:").expect("transfer-encoding pattern")
    })
}

fn cookie_line() -> &'static Regex {
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    PATTERN.get_or_init(|| Regex::new(r"(?i)^\s*cookie\s*:").expect("cookie pattern"))
}

fn multipart_or_json() -> &'static Regex {
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    PATTERN.get_or_init(|| Regex::new(r"(?i)multipart/form-data|json").expect("multipart pattern"))
}

fn chunked_word() -> &'static Regex {
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    PATTERN.get_or_init(|| Regex::new(r"(?i)\bchunked\b").expect("chunked pattern"))
}

fn find_transfer_encoding(lines: &[String]) -> String {
    lines
        .iter()
        .find(|line| transfer_encoding_line().is_match(line))
        .cloned()
        .unwrap_or_default()
}

fn update_absolute_target(request_line: &str, host: &str) -> String {
    let Some(captures) = request_line_pattern().captures(request_line) else {
        return request_line.to_owned();
    };
    let target = scheme_authority_pattern()
        .replace(&captures[3], |found: &Captures| {
            format!("{}{}", &found[1], host)
        })
        .into_owned();
    format!(
        "{}{}{}{}{}{}",
        &captures[1], &captures[2], target, &captures[4], &captures[5], &captures[6]
    )
}

fn set_query_param(request_line: &str, name: &str, value: &str) -> Result<String, String> {
    let captures = request_line_pattern()
        .captures(request_line)
        .ok_or_else(|| {
            "Cannot set a query parameter because the request line is malformed".to_string()
        })?;
    let target = &captures[3];
    let (without_fragment, fragment) = match target.find('#') {
        Some(index) => (&target[..index], &target[index..]),
        None => (target, ""),
    };
    let (base, query) = match without_fragment.find('?') {
        Some(index) => (&without_fragment[..index], &without_fragment[index + 1..]),
        None => (without_fragment, ""),
    };
    Ok(format!(
        "{}{}{}?{}{}{}{}{}",
        &captures[1],
        &captures[2],
        base,
        set_url_encoded_pair(query, name, value),
        fragment,
        &captures[4],
        &captures[5],
        &captures[6]
    ))
}

fn set_url_encoded_pair(pairs: &str, name: &str, value: &str) -> String {
    let entry = format!(
        "{}={}",
        encode_uri_component(name),
        encode_uri_component(value)
    );
    let mut next: Vec<String> = Vec::new();
    let mut replaced = false;
    if !pairs.is_empty() {
        for pair in pairs.split('&') {
            let pair_name = pair.split('=').next().unwrap_or("");
            if decode_form_component(pair_name) == name {
                if !replaced {
                    next.push(entry.clone());
                    replaced = true;
                }
                continue;
            }
            next.push(pair.to_owned());
        }
    }
    if !replaced {
        next.push(entry);
    }
    next.join("&")
}

fn decode_form_component(value: &str) -> String {
    decode_uri_component(&value.replace('+', " ")).unwrap_or_else(|| value.to_owned())
}

fn decode_uri_component(value: &str) -> Option<String> {
    let bytes = value.as_bytes();
    let mut output = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' {
            let high = hex_value(*bytes.get(index + 1)?)?;
            let low = hex_value(*bytes.get(index + 2)?)?;
            output.push(high * 16 + low);
            index += 3;
        } else {
            output.push(bytes[index]);
            index += 1;
        }
    }
    String::from_utf8(output).ok()
}

fn hex_value(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

fn encode_uri_component(value: &str) -> String {
    let mut output = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || b"-_.!~*'()".contains(&byte) {
            output.push(byte as char);
        } else {
            output.push_str(&format!("%{byte:02X}"));
        }
    }
    output
}

fn set_header(lines: &mut Vec<String>, key: &str, value: &str) -> Result<(), String> {
    if key.is_empty() || key.contains(['\r', '\n', '\0', ':']) || value.contains(['\r', '\n', '\0'])
    {
        return Err(
            "Replay environment header names and values cannot contain invalid characters".into(),
        );
    }
    let wanted = key.trim().to_lowercase();
    let matches: Vec<usize> = (1..lines.len())
        .filter(|&index| match lines[index].find(':') {
            Some(colon) => lines[index][..colon].trim().to_lowercase() == wanted,
            None => false,
        })
        .collect();
    let Some(&first) = matches.first() else {
        lines.push(format!("{key}: {value}"));
        return Ok(());
    };
    let colon = lines[first].find(':').unwrap_or(0);
    let original_name = lines[first][..colon].to_owned();
    lines[first] = format!("{original_name}: {value}");
    for &index in matches[1..].iter().rev() {
        lines.remove(index);
    }
    Ok(())
}

fn set_cookie(lines: &mut Vec<String>, name: &str, value: &str) -> Result<(), String> {
    if name.is_empty() || !is_token(name) || value.contains([';', '\r', '\n', '\0']) {
        return Err("Cookie environment names and values cannot contain invalid characters".into());
    }
    let mut cookie_lines: Vec<usize> = Vec::new();
    let mut cookies: Vec<String> = Vec::new();
    for (index, line) in lines.iter().enumerate().skip(1) {
        let Some(colon) = line.find(':') else {
            continue;
        };
        if line[..colon].trim().to_lowercase() != "cookie" {
            continue;
        }
        cookie_lines.push(index);
        for item in line[colon + 1..].split(';') {
            let trimmed = item.trim();
            if trimmed.is_empty() {
                continue;
            }
            let item_name = match trimmed.find('=') {
                Some(equals) => trimmed[..equals].trim(),
                None => trimmed,
            };
            if item_name != name {
                cookies.push(trimmed.to_owned());
            }
        }
    }
    cookies.push(format!("{name}={value}"));
    let insert_at = match cookie_lines.first() {
        Some(&first) => lines[..first]
            .iter()
            .filter(|line| !cookie_line().is_match(line))
            .count(),
        None => lines.len(),
    };
    for &index in cookie_lines.iter().rev() {
        lines.remove(index);
    }
    lines.insert(insert_at, format!("Cookie: {}", cookies.join("; ")));
    Ok(())
}

fn parse_json_value(value: &str) -> OrderedJson {
    serde_json::from_str(value).unwrap_or_else(|_| OrderedJson::String(value.to_owned()))
}

fn set_json_path(
    root: &mut Vec<(String, OrderedJson)>,
    key: &str,
    value: OrderedJson,
) -> Result<(), String> {
    let path = json_path(key);
    let Some((last, parents)) = path.split_last() else {
        return Err("JSON field key is empty or malformed".into());
    };
    let mut current = root;
    for segment in parents {
        let index = match current.iter().position(|(name, _)| name == segment) {
            Some(index) => index,
            None => {
                current.push((segment.clone(), OrderedJson::Object(Vec::new())));
                current.len() - 1
            }
        };
        current = match &mut current[index].1 {
            OrderedJson::Object(next) => next,
            _ => {
                return Err(format!(
                    "Cannot apply JSON field '{key}' because its parent is not an object"
                ))
            }
        };
    }
    match current.iter().position(|(name, _)| name == last) {
        Some(index) => current[index].1 = value,
        None => current.push((last.clone(), value)),
    }
    Ok(())
}

#[derive(Clone, Debug, PartialEq)]
enum OrderedJson {
    Null,
    Bool(bool),
    Number(serde_json::Number),
    String(String),
    Array(Vec<OrderedJson>),
    Object(Vec<(String, OrderedJson)>),
}

impl<'de> Deserialize<'de> for OrderedJson {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct JsonVisitor;

        impl<'de> serde::de::Visitor<'de> for JsonVisitor {
            type Value = OrderedJson;

            fn expecting(&self, formatter: &mut std::fmt::Formatter) -> std::fmt::Result {
                formatter.write_str("any JSON value")
            }

            fn visit_unit<E>(self) -> Result<OrderedJson, E> {
                Ok(OrderedJson::Null)
            }

            fn visit_bool<E>(self, value: bool) -> Result<OrderedJson, E> {
                Ok(OrderedJson::Bool(value))
            }

            fn visit_i64<E>(self, value: i64) -> Result<OrderedJson, E> {
                Ok(OrderedJson::Number(value.into()))
            }

            fn visit_u64<E>(self, value: u64) -> Result<OrderedJson, E> {
                Ok(OrderedJson::Number(value.into()))
            }

            fn visit_f64<E: serde::de::Error>(self, value: f64) -> Result<OrderedJson, E> {
                serde_json::Number::from_f64(value)
                    .map(OrderedJson::Number)
                    .ok_or_else(|| E::custom("number is not finite"))
            }

            fn visit_str<E>(self, value: &str) -> Result<OrderedJson, E> {
                Ok(OrderedJson::String(value.to_owned()))
            }

            fn visit_string<E>(self, value: String) -> Result<OrderedJson, E> {
                Ok(OrderedJson::String(value))
            }

            fn visit_seq<A: serde::de::SeqAccess<'de>>(
                self,
                mut seq: A,
            ) -> Result<OrderedJson, A::Error> {
                let mut items = Vec::new();
                while let Some(item) = seq.next_element::<OrderedJson>()? {
                    items.push(item);
                }
                Ok(OrderedJson::Array(items))
            }

            fn visit_map<A: serde::de::MapAccess<'de>>(
                self,
                mut map: A,
            ) -> Result<OrderedJson, A::Error> {
                let mut entries: Vec<(String, OrderedJson)> = Vec::new();
                while let Some((key, value)) = map.next_entry::<String, OrderedJson>()? {
                    match entries.iter_mut().find(|(name, _)| *name == key) {
                        Some(entry) => entry.1 = value,
                        None => entries.push((key, value)),
                    }
                }
                Ok(OrderedJson::Object(entries))
            }
        }

        deserializer.deserialize_any(JsonVisitor)
    }
}

impl serde::Serialize for OrderedJson {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::{SerializeMap, SerializeSeq};
        match self {
            OrderedJson::Null => serializer.serialize_unit(),
            OrderedJson::Bool(value) => serializer.serialize_bool(*value),
            OrderedJson::Number(value) => value.serialize(serializer),
            OrderedJson::String(value) => serializer.serialize_str(value),
            OrderedJson::Array(items) => {
                let mut seq = serializer.serialize_seq(Some(items.len()))?;
                for item in items {
                    seq.serialize_element(item)?;
                }
                seq.end()
            }
            OrderedJson::Object(entries) => {
                let mut map = serializer.serialize_map(Some(entries.len()))?;
                for (key, value) in entries {
                    map.serialize_entry(key, value)?;
                }
                map.end()
            }
        }
    }
}

fn resolve_placeholder_bytes(raw: &[u8], placeholders: &[(&str, &str)]) -> Vec<u8> {
    let mut values: HashMap<String, &str> = HashMap::new();
    for (name, value) in placeholders {
        values.entry(name.to_ascii_lowercase()).or_insert(*value);
    }
    let mut current = raw.to_vec();
    for _ in 0..MAX_PLACEHOLDER_PASSES {
        let next = replace_placeholder_pass(&current, &values);
        if next == current {
            break;
        }
        current = next;
    }
    current
}

fn replace_placeholder_pass(raw: &[u8], values: &HashMap<String, &str>) -> Vec<u8> {
    let mut output = Vec::with_capacity(raw.len());
    let mut index = 0;
    while index < raw.len() {
        if raw[index..].starts_with(b"{{") {
            if let Some((name, end)) = match_placeholder_token(raw, index) {
                if let Some(value) = values.get(&name.to_ascii_lowercase()) {
                    output.extend_from_slice(value.as_bytes());
                    index = end;
                    continue;
                }
            }
        }
        output.push(raw[index]);
        index += 1;
    }
    output
}

fn match_placeholder_token(raw: &[u8], start: usize) -> Option<(&str, usize)> {
    let is_space = |byte: u8| matches!(byte, b' ' | b'\t' | b'\n' | b'\r' | 0x0b | 0x0c);
    let mut index = start + 2;
    while index < raw.len() && is_space(raw[index]) {
        index += 1;
    }
    let name_start = index;
    match raw.get(index) {
        Some(byte) if byte.is_ascii_alphabetic() || *byte == b'_' => index += 1,
        _ => return None,
    }
    while index < raw.len()
        && (raw[index].is_ascii_alphanumeric() || matches!(raw[index], b'_' | b'.' | b'-'))
    {
        index += 1;
    }
    let name_end = index;
    while index < raw.len() && is_space(raw[index]) {
        index += 1;
    }
    if raw.get(index..index + 2) != Some(b"}}") {
        return None;
    }
    let name = std::str::from_utf8(&raw[name_start..name_end]).ok()?;
    Some((name, index + 2))
}

pub fn synchronize_content_length(raw: &[u8]) -> Vec<u8> {
    let (header_end, separator_length) = find_header_separator(raw);
    if separator_length == 0 {
        return raw.to_vec();
    }
    let body_length = raw.len() - header_end - separator_length;
    let head_text = String::from_utf8_lossy(&raw[..header_end]).into_owned();
    let head_lines = split_lines(&head_text);
    if chunked_word().is_match(&find_transfer_encoding(&head_lines)) {
        return raw.to_vec();
    }

    let mut changed = false;
    let mut output = String::with_capacity(head_text.len());
    let mut rest = head_text.as_str();
    while !rest.is_empty() {
        let (line, terminator, remainder) = match rest.find(['\r', '\n']) {
            Some(index) => {
                let after = &rest[index..];
                let terminator_length = if after.starts_with("\r\n") { 2 } else { 1 };
                (
                    &rest[..index],
                    &rest[index..index + terminator_length],
                    &rest[index + terminator_length..],
                )
            }
            None => (rest, "", ""),
        };
        output.push_str(&rewrite_content_length_line(
            line,
            body_length,
            &mut changed,
        ));
        output.push_str(terminator);
        rest = remainder;
    }
    if !changed {
        return raw.to_vec();
    }
    let mut bytes = output.into_bytes();
    bytes.extend_from_slice(&raw[header_end..]);
    bytes
}

fn rewrite_content_length_line(line: &str, body_length: usize, changed: &mut bool) -> String {
    let Some(colon) = line.find(':') else {
        return line.to_owned();
    };
    let name = line[..colon].trim_end_matches([' ', '\t']);
    if name.starts_with([' ', '\t']) || !name.eq_ignore_ascii_case("content-length") {
        return line.to_owned();
    }
    let after_colon = &line[colon + 1..];
    let delimiter_value = after_colon.trim_start_matches([' ', '\t']);
    let delimiter = &line[name.len()..line.len() - delimiter_value.len()];
    let trailing = &delimiter_value[delimiter_value.trim_end_matches([' ', '\t']).len()..];
    let next_value = format!("{body_length}{trailing}");
    if delimiter_value == next_value {
        return line.to_owned();
    }
    *changed = true;
    format!("{name}{delimiter}{next_value}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn variable(kind: EnvironmentKind, key: &str, value: &str) -> EnvironmentVariable {
        EnvironmentVariable {
            id: format!("{kind:?}-{key}").to_lowercase(),
            kind,
            key: key.into(),
            value: value.into(),
            enabled: true,
        }
    }

    fn api_key(value: &str) -> EnvironmentVariable {
        variable(EnvironmentKind::Header, "X-Api-Key", value)
    }

    mod apply_to_raw {
        use super::*;

        #[derive(Deserialize)]
        struct SharedCases {
            cases: Vec<SharedCase>,
        }

        #[derive(Deserialize)]
        struct SharedCase {
            name: String,
            input: String,
            variables: Vec<EnvironmentVariable>,
            expected: Option<String>,
            #[serde(default)]
            error: bool,
        }

        #[test]
        fn matches_the_shared_cases() {
            let shared: SharedCases = serde_json::from_str(include_str!(
                "../../../tests/fixtures/environment-apply-cases.json"
            ))
            .expect("parse the shared environment cases");
            let mut failures = Vec::new();

            for case in &shared.cases {
                let result = apply_to_raw(case.input.as_bytes(), &case.variables)
                    .map(|bytes| String::from_utf8_lossy(&bytes).into_owned());
                let passed = match &result {
                    Ok(actual) => !case.error && case.expected.as_ref() == Some(actual),
                    Err(_) => case.error,
                };
                if !passed {
                    failures.push(format!("{}: got {result:?}", case.name));
                }
            }

            assert!(
                failures.is_empty(),
                "failed cases:\n{}",
                failures.join("\n")
            );
        }

        #[test]
        fn keeps_a_non_utf8_body_byte_for_byte_when_rewriting_headers() {
            // PNG signature: the 0x89 lead byte is not valid UTF-8 on its own.
            let body = b"\x89PNG\r\n\x1a\n\xff\x00";
            let mut request = b"POST /upload HTTP/1.1\r\nHost: api.example.com\r\n\r\n".to_vec();
            request.extend_from_slice(body);

            let result = apply_to_raw(&request, &[api_key("k-2b7e1516")]).expect("apply header");

            assert!(result.ends_with(body));
        }

        #[test]
        fn keeps_a_non_utf8_body_byte_for_byte_when_substituting_placeholders() {
            let body = b"\x89PNG\r\n\x1a\n\xff\x00";
            let mut request = b"POST /upload HTTP/1.1\r\nHost: {{apiHost}}\r\n\r\n".to_vec();
            request.extend_from_slice(body);
            let host = variable(EnvironmentKind::Placeholder, "apiHost", "api.example.com");

            let result = apply_to_raw(&request, &[host]).expect("apply placeholder");

            assert!(result.starts_with(b"POST /upload HTTP/1.1\r\nHost: api.example.com\r\n"));
            assert!(result.ends_with(body));
        }
    }

    mod apply_to_request {
        use super::*;

        #[test]
        fn updates_content_length_to_match_the_rewritten_body() {
            let body = br#"{"role":"viewer"}"#.to_vec();
            let request = Request::builder()
                .method("PATCH")
                .uri("/users/7")
                .header("Host", "api.example.com")
                .header("Content-Type", "application/json")
                .header("Content-Length", body.len())
                .body(body)
                .expect("build request");
            let role = variable(EnvironmentKind::JsonField, "role", "administrator");

            let rewritten = apply_to_request(&request, &[role]).expect("apply JSON field");

            assert_eq!(rewritten.body(), br#"{"role":"administrator"}"#);
            assert_eq!(
                rewritten.headers()["content-length"],
                rewritten.body().len().to_string().as_str()
            );
        }
    }

    mod check {
        use super::*;

        #[test]
        fn reports_enabled_variables_that_set_the_same_target_differently() {
            let variables = [api_key("k-staging"), api_key("k-production")];

            assert!(check(&variables).is_err());
        }

        #[test]
        fn ignores_disabled_variables() {
            let disabled = EnvironmentVariable {
                enabled: false,
                ..api_key("k-staging")
            };

            assert_eq!(check(&[disabled, api_key("k-production")]), Ok(()));
        }
    }

    mod synchronize_content_length {
        use super::*;

        #[test]
        fn rewrites_a_content_length_that_no_longer_matches_the_body() {
            let raw = b"POST /login HTTP/1.1\r\nContent-Length: 2\r\n\r\nusername=alice";

            let synced = synchronize_content_length(raw);

            assert_eq!(
                synced,
                b"POST /login HTTP/1.1\r\nContent-Length: 14\r\n\r\nusername=alice"
            );
        }

        #[test]
        fn leaves_a_chunked_request_unchanged() {
            let raw = b"POST /login HTTP/1.1\r\nTransfer-Encoding: chunked\r\nContent-Length: 2\r\n\r\ne\r\nusername=alice\r\n0\r\n\r\n";

            assert_eq!(synchronize_content_length(raw), raw);
        }
    }
}
