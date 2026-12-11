use base64::{engine::general_purpose, Engine as _};
use percent_encoding::{percent_decode_str, utf8_percent_encode, AsciiSet, CONTROLS};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::error::{Result, WitnessError};

const URL_ENCODE_SET: &AsciiSet = &CONTROLS
    .add(b' ')
    .add(b'!')
    .add(b'"')
    .add(b'#')
    .add(b'$')
    .add(b'%')
    .add(b'&')
    .add(b'\'')
    .add(b'(')
    .add(b')')
    .add(b'*')
    .add(b'+')
    .add(b',')
    .add(b'/')
    .add(b':')
    .add(b';')
    .add(b'=')
    .add(b'?')
    .add(b'@')
    .add(b'[')
    .add(b']');

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DecodeResult {
    pub output: String,
    pub detected: String,
    pub steps: Vec<String>,
}

pub const MAX_DECODER_INPUT: usize = 5 * 1024 * 1024;

pub fn transform(input: &str, operation: &str, pad_base64_output: bool) -> Result<DecodeResult> {
    if input.len() > MAX_DECODER_INPUT {
        return Err(WitnessError::Other(anyhow::anyhow!(
            "decoder input exceeds 5 MiB"
        )));
    }
    let output = match operation {
        "urlEncode" => utf8_percent_encode(input, URL_ENCODE_SET).to_string(),
        "urlDecode" => percent_decode_str(input)
            .decode_utf8()
            .map_err(|error| WitnessError::Other(anyhow::anyhow!(error)))?
            .into_owned(),
        "base64Encode" => {
            if pad_base64_output {
                general_purpose::STANDARD.encode(input)
            } else {
                general_purpose::STANDARD_NO_PAD.encode(input)
            }
        }
        "base64Decode" => decode_base64(input)?,
        "base64UrlEncode" => general_purpose::URL_SAFE_NO_PAD.encode(input),
        "base64UrlDecode" => decode_base64_url(input)?,
        "hexEncode" => input
            .as_bytes()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect(),
        "hexDecode" => decode_hex(input)?,
        "htmlEncode" => html_escape::encode_safe(input).to_string(),
        "htmlDecode" => html_escape::decode_html_entities(input).to_string(),
        "unicodeEncode" => input
            .encode_utf16()
            .map(|unit| format!("\\u{unit:04X}"))
            .collect(),
        "unicodeDecode" => decode_unicode(input)?,
        "formEncode" => form_encode(input),
        "formDecode" => form_decode(input)?,
        "jsonPretty" => format_json(input, true)?,
        "jsonMinify" => format_json(input, false)?,
        "queryToJson" => query_to_json(input)?,
        "jsonToQuery" => json_to_query(input)?,
        "jwtDecode" => decode_jwt(input)?,
        "smartDecode" => return smart_decode(input),
        "detect" => input.to_string(),
        _ => {
            return Err(WitnessError::Other(anyhow::anyhow!(
                "unknown decoder operation: {operation}"
            )))
        }
    };
    Ok(DecodeResult {
        detected: detect_encoding(if operation == "detect" {
            input
        } else {
            &output
        }),
        output,
        steps: vec![operation.into()],
    })
}

pub fn detect_encoding(input: &str) -> String {
    let trimmed = input.trim();
    if trimmed.split('.').count() == 3
        && trimmed
            .split('.')
            .take(2)
            .all(|part| general_purpose::URL_SAFE_NO_PAD.decode(part).is_ok())
    {
        return "JWT".into();
    }
    if let Some(hash) = detect_hash(trimmed) {
        return hash;
    }
    if trimmed.contains("%") && percent_decode_str(trimmed).decode_utf8().is_ok() {
        return "URL encoded".into();
    }
    if trimmed.contains("&") && trimmed.contains(';') {
        return "HTML entities".into();
    }
    if trimmed.contains("\\u") {
        return "Unicode escapes".into();
    }
    if is_hex(trimmed) {
        return "Hex".into();
    }
    if trimmed.len() >= 4 && decode_base64(trimmed).is_ok() {
        return "Base64".into();
    }
    "Plain text".into()
}

pub fn detect_hash(input: &str) -> Option<String> {
    if !input.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    let name = match input.len() {
        32 => "MD5 / NTLM",
        40 => "SHA-1",
        56 => "SHA-224",
        64 => "SHA-256",
        96 => "SHA-384",
        128 => "SHA-512",
        _ => return None,
    };
    Some(format!("{name} candidate ({} bits)", input.len() * 4))
}

fn smart_decode(input: &str) -> Result<DecodeResult> {
    let mut value = input.to_string();
    let mut steps = Vec::new();
    for _ in 0..8 {
        let candidate = if value.contains('%') {
            percent_decode_str(&value)
                .decode_utf8()
                .ok()
                .map(|value| value.into_owned())
                .filter(|next| next != &value)
                .map(|value| (value, "URL"))
        } else if value.contains("&") && value.contains(';') {
            let next = html_escape::decode_html_entities(&value).to_string();
            (next != value).then_some((next, "HTML"))
        } else if value.contains("\\u") {
            decode_unicode(&value)
                .ok()
                .filter(|next| next != &value)
                .map(|value| (value, "Unicode"))
        } else if is_hex(value.trim()) {
            decode_hex(&value)
                .ok()
                .filter(|next| next != &value)
                .filter(|next| is_likely_text(next))
                .map(|value| (value, "Hex"))
        } else if value.trim().len() >= 4 {
            decode_base64(&value)
                .ok()
                .filter(|next| next != &value)
                .filter(|next| is_likely_text(next))
                .map(|value| (value, "Base64"))
        } else {
            None
        };
        let Some((next, step)) = candidate else { break };
        if next == value || next.chars().any(|character| character == '\0') {
            break;
        }
        value = next;
        steps.push(step.into());
    }
    Ok(DecodeResult {
        detected: detect_encoding(&value),
        output: value,
        steps,
    })
}

fn decode_base64(input: &str) -> Result<String> {
    let input = input.trim();
    let bytes = general_purpose::STANDARD
        .decode(input)
        .or_else(|_| general_purpose::STANDARD_NO_PAD.decode(input))
        .or_else(|_| general_purpose::URL_SAFE.decode(input))
        .or_else(|_| general_purpose::URL_SAFE_NO_PAD.decode(input))
        .map_err(|error| WitnessError::Other(anyhow::anyhow!(error)))?;
    String::from_utf8(bytes).map_err(|error| WitnessError::Other(error.into()))
}

fn decode_base64_url(input: &str) -> Result<String> {
    let input = input.trim();
    let bytes = general_purpose::URL_SAFE
        .decode(input)
        .or_else(|_| general_purpose::URL_SAFE_NO_PAD.decode(input))
        .map_err(|error| WitnessError::Other(anyhow::anyhow!(error)))?;
    String::from_utf8(bytes).map_err(|error| WitnessError::Other(error.into()))
}

fn form_encode(input: &str) -> String {
    utf8_percent_encode(input, URL_ENCODE_SET)
        .to_string()
        .replace("%20", "+")
}

fn form_decode(input: &str) -> Result<String> {
    percent_decode_str(&input.replace('+', " "))
        .decode_utf8()
        .map_err(|error| WitnessError::Other(anyhow::anyhow!(error)))
        .map(|value| value.into_owned())
}

fn format_json(input: &str, pretty: bool) -> Result<String> {
    let value: Value = serde_json::from_str(input)
        .map_err(|error| WitnessError::Other(anyhow::anyhow!("invalid JSON: {error}")))?;
    let result = if pretty {
        serde_json::to_string_pretty(&value)
    } else {
        serde_json::to_string(&value)
    };
    result.map_err(|error| WitnessError::Other(error.into()))
}

fn query_to_json(input: &str) -> Result<String> {
    let query = input.trim().strip_prefix('?').unwrap_or(input.trim());
    let mut object = Map::new();
    for item in query.split('&').filter(|item| !item.is_empty()) {
        let (raw_name, raw_value) = item.split_once('=').unwrap_or((item, ""));
        let name = form_decode(raw_name)?;
        let value = Value::String(form_decode(raw_value)?);
        match object.get_mut(&name) {
            Some(Value::Array(values)) => values.push(value),
            Some(existing) => {
                let previous = existing.take();
                *existing = Value::Array(vec![previous, value]);
            }
            None => {
                object.insert(name, value);
            }
        }
    }
    serde_json::to_string_pretty(&Value::Object(object))
        .map_err(|error| WitnessError::Other(error.into()))
}

fn json_to_query(input: &str) -> Result<String> {
    let value: Value = serde_json::from_str(input)
        .map_err(|error| WitnessError::Other(anyhow::anyhow!("invalid JSON: {error}")))?;
    let Value::Object(object) = value else {
        return Err(WitnessError::Other(anyhow::anyhow!(
            "query encoding expects a JSON object"
        )));
    };

    let mut pairs = Vec::new();
    for (name, value) in object {
        match value {
            Value::Array(values) => {
                for value in values {
                    pairs.push(query_pair(&name, &value)?);
                }
            }
            value => pairs.push(query_pair(&name, &value)?),
        }
    }
    Ok(pairs.join("&"))
}

fn query_pair(name: &str, value: &Value) -> Result<String> {
    let value = match value {
        Value::String(value) => value.clone(),
        Value::Number(value) => value.to_string(),
        Value::Bool(value) => value.to_string(),
        Value::Null => String::new(),
        Value::Array(_) | Value::Object(_) => {
            return Err(WitnessError::Other(anyhow::anyhow!(
                "query values must be strings, numbers, booleans, null, or arrays of those values"
            )))
        }
    };
    Ok(format!("{}={}", form_encode(name), form_encode(&value)))
}

fn is_likely_text(value: &str) -> bool {
    let characters = value.chars().count();
    characters > 0
        && value
            .chars()
            .filter(|character| character.is_control() && !matches!(character, '\n' | '\r' | '\t'))
            .count()
            * 8
            <= characters
}

fn is_hex(input: &str) -> bool {
    let compact: String = input
        .chars()
        .filter(|character| !character.is_whitespace())
        .collect();
    compact.len() >= 2
        && compact.len().is_multiple_of(2)
        && compact.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn decode_hex(input: &str) -> Result<String> {
    let compact: String = input
        .chars()
        .filter(|character| !character.is_whitespace())
        .collect();
    if !is_hex(&compact) {
        return Err(WitnessError::Other(anyhow::anyhow!(
            "hex input must contain complete byte pairs"
        )));
    }
    let bytes = compact
        .as_bytes()
        .chunks(2)
        .map(|pair| {
            std::str::from_utf8(pair)
                .ok()
                .and_then(|value| u8::from_str_radix(value, 16).ok())
                .ok_or_else(|| WitnessError::Other(anyhow::anyhow!("invalid hex byte")))
        })
        .collect::<Result<Vec<_>>>()?;
    String::from_utf8(bytes).map_err(|error| WitnessError::Other(error.into()))
}

fn decode_unicode(input: &str) -> Result<String> {
    let mut units = Vec::new();
    let bytes = input.as_bytes();
    let mut index = 0;
    while index < bytes.len() {
        if index + 6 <= bytes.len() && &bytes[index..index + 2] == b"\\u" {
            let value = std::str::from_utf8(&bytes[index + 2..index + 6])
                .ok()
                .and_then(|value| u16::from_str_radix(value, 16).ok())
                .ok_or_else(|| WitnessError::Other(anyhow::anyhow!("invalid Unicode escape")))?;
            units.push(value);
            index += 6;
        } else {
            let character = input[index..]
                .chars()
                .next()
                .expect("index is inside the input");
            let mut encoded = [0_u16; 2];
            units.extend_from_slice(character.encode_utf16(&mut encoded));
            index += character.len_utf8();
        }
    }
    String::from_utf16(&units).map_err(|error| WitnessError::Other(error.into()))
}

fn decode_jwt(input: &str) -> Result<String> {
    let parts: Vec<_> = input.trim().split('.').collect();
    if parts.len() != 3 {
        return Err(WitnessError::Other(anyhow::anyhow!(
            "JWT must have three segments"
        )));
    }
    let decode_json = |part: &str| -> Result<serde_json::Value> {
        let bytes = general_purpose::URL_SAFE_NO_PAD
            .decode(part)
            .map_err(|error| WitnessError::Other(error.into()))?;
        serde_json::from_slice(&bytes).map_err(|error| WitnessError::Other(error.into()))
    };
    serde_json::to_string_pretty(&serde_json::json!({
        "header": decode_json(parts[0])?,
        "payload": decode_json(parts[1])?,
        "signature": parts[2],
        "verified": false,
    }))
    .map_err(|error| WitnessError::Other(error.into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Accented Latin text plus a character outside the Basic Multilingual Plane,
    /// which UTF-16 escapes must encode as a surrogate pair.
    const NON_ASCII_TEXT: &str = "Café crème 𝄞";
    const URL_WITH_QUERY: &str = "https://example.com/?page=10";

    fn output(input: &str, operation: &str) -> String {
        transform(input, operation, true)
            .unwrap_or_else(|error| panic!("{operation} failed: {error}"))
            .output
    }

    mod transform {
        use super::*;

        #[test]
        fn round_trips_non_ascii_text_through_each_reversible_encoding() {
            let pairs = [
                ("urlEncode", "urlDecode"),
                ("formEncode", "formDecode"),
                ("base64Encode", "base64Decode"),
                ("base64UrlEncode", "base64UrlDecode"),
                ("hexEncode", "hexDecode"),
                ("htmlEncode", "htmlDecode"),
                ("unicodeEncode", "unicodeDecode"),
            ];

            for (encode, decode) in pairs {
                let encoded = output(NON_ASCII_TEXT, encode);

                assert_eq!(output(&encoded, decode), NON_ASCII_TEXT, "{encode}");
            }
        }

        #[test]
        fn url_encoding_escapes_reserved_characters_and_utf8_bytes() {
            assert_eq!(
                output("a b&c=d/é?", "urlEncode"),
                "a%20b%26c%3Dd%2F%C3%A9%3F"
            );
        }

        #[test]
        fn form_encoding_writes_spaces_as_plus() {
            assert_eq!(
                output("city=São Paulo", "formEncode"),
                "city%3DS%C3%A3o+Paulo"
            );
        }

        #[test]
        fn form_decoding_reads_plus_as_a_space_but_url_decoding_does_not() {
            assert_eq!(output("q=a+b", "formDecode"), "q=a b");
            assert_eq!(output("q=a+b", "urlDecode"), "q=a+b");
        }

        #[test]
        fn base64_encoding_pads_only_when_asked() {
            let padded = transform("admin", "base64Encode", true).unwrap().output;
            let unpadded = transform("admin", "base64Encode", false).unwrap().output;

            assert_eq!(padded, "YWRtaW4=");
            assert_eq!(unpadded, "YWRtaW4");
        }

        #[test]
        fn base64_decoding_accepts_both_alphabets_with_or_without_padding() {
            let encodings = [
                (
                    "standard, padded",
                    "aHR0cHM6Ly9leGFtcGxlLmNvbS8/cGFnZT0xMA==",
                ),
                (
                    "standard, unpadded",
                    "aHR0cHM6Ly9leGFtcGxlLmNvbS8/cGFnZT0xMA",
                ),
                (
                    "URL-safe, padded",
                    "aHR0cHM6Ly9leGFtcGxlLmNvbS8_cGFnZT0xMA==",
                ),
                (
                    "URL-safe, unpadded",
                    "aHR0cHM6Ly9leGFtcGxlLmNvbS8_cGFnZT0xMA",
                ),
            ];

            for (name, encoded) in encodings {
                assert_eq!(output(encoded, "base64Decode"), URL_WITH_QUERY, "{name}");
            }
        }

        #[test]
        fn base64_url_encoding_uses_the_url_safe_alphabet_without_padding() {
            assert_eq!(
                output(URL_WITH_QUERY, "base64UrlEncode"),
                "aHR0cHM6Ly9leGFtcGxlLmNvbS8_cGFnZT0xMA"
            );
        }

        #[test]
        fn hex_decoding_ignores_whitespace_between_bytes() {
            assert_eq!(output("61 64\n6d 69 6e", "hexDecode"), "admin");
        }

        #[test]
        fn html_encoding_escapes_markup_characters() {
            let encoded = output(r#"<img src=x onerror="alert('1')">"#, "htmlEncode");

            assert!(!encoded.contains(['<', '>', '"', '\'']), "{encoded}");
        }

        #[test]
        fn unicode_encoding_writes_utf16_escapes_with_surrogate_pairs() {
            assert_eq!(output("é𝄞", "unicodeEncode"), r"\u00E9\uD834\uDD1E");
        }

        #[test]
        fn unicode_decoding_keeps_text_around_the_escapes() {
            assert_eq!(output(r"caf\u00e9 𝄞 \u0021", "unicodeDecode"), "café 𝄞 !");
        }

        #[test]
        fn json_minify_removes_insignificant_whitespace() {
            assert_eq!(
                output(
                    "{\n  \"id\": 7,\n  \"tags\": [ \"a\", \"b\" ]\n}",
                    "jsonMinify"
                ),
                r#"{"id":7,"tags":["a","b"]}"#
            );
        }

        #[test]
        fn json_pretty_indents_nested_values() {
            assert_eq!(
                output(r#"{"user":{"id":7}}"#, "jsonPretty"),
                "{\n  \"user\": {\n    \"id\": 7\n  }\n}"
            );
        }

        #[test]
        fn query_to_json_collects_repeated_names_into_arrays() {
            let json = output("?role=admin&role=editor&q=a+b%26c", "queryToJson");

            let value: Value = serde_json::from_str(&json).unwrap();
            assert_eq!(
                value,
                serde_json::json!({ "role": ["admin", "editor"], "q": "a b&c" })
            );
        }

        #[test]
        fn json_to_query_repeats_names_for_arrays_and_stringifies_scalars() {
            let query = output(
                r#"{"id":[1,2],"active":true,"note":null,"q":"a b"}"#,
                "jsonToQuery",
            );

            let mut pairs: Vec<_> = query.split('&').collect();
            pairs.sort_unstable();
            assert_eq!(pairs, ["active=true", "id=1", "id=2", "note=", "q=a+b"]);
        }

        #[test]
        fn jwt_decoding_shows_header_and_payload_as_unverified() {
            let token = "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiJ1c2VyLTQyIn0.c2lnbmF0dXJl";

            let decoded: Value = serde_json::from_str(&output(token, "jwtDecode")).unwrap();

            assert_eq!(decoded["header"]["alg"], "HS256");
            assert_eq!(decoded["payload"]["sub"], "user-42");
            assert_eq!(decoded["verified"], false);
        }

        #[test]
        fn rejects_input_the_operation_cannot_decode() {
            let cases = [
                ("urlDecode", "%FF", "percent-escapes that are not UTF-8"),
                ("formDecode", "name=%C3", "a truncated UTF-8 sequence"),
                ("base64Decode", "not base64!", "characters outside base64"),
                ("base64Decode", "/w==", "bytes that are not UTF-8"),
                ("base64UrlDecode", "a+b/", "the standard alphabet"),
                ("hexDecode", "abc", "an incomplete byte"),
                ("hexDecode", "zz", "characters outside hex"),
                ("unicodeDecode", r"\uZZZZ", "an escape that is not hex"),
                ("unicodeDecode", r"\uD834", "an unpaired surrogate"),
                ("jsonPretty", r#"{"id":"#, "truncated JSON"),
                ("jsonToQuery", "[1,2]", "JSON that is not an object"),
                ("jsonToQuery", r#"{"filter":{"id":1}}"#, "a nested object"),
                ("jwtDecode", "header.payload", "two segments"),
                (
                    "jwtDecode",
                    "bm90IGpzb24.e30.sig",
                    "a header that is not JSON",
                ),
            ];

            for (operation, input, reason) in cases {
                assert!(
                    transform(input, operation, true).is_err(),
                    "{operation} with {reason}"
                );
            }
        }

        #[test]
        fn rejects_an_unknown_operation() {
            assert!(transform("admin", "rot13", true).is_err());
        }

        #[test]
        fn accepts_input_at_the_size_limit() {
            let largest = "a".repeat(MAX_DECODER_INPUT);

            assert!(transform(&largest, "base64Encode", true).is_ok());
        }

        #[test]
        fn rejects_input_over_the_size_limit() {
            let oversized = "a".repeat(MAX_DECODER_INPUT + 1);

            assert!(transform(&oversized, "base64Encode", true).is_err());
        }

        #[test]
        fn smart_decode_unwraps_nested_encodings_in_order() {
            // A URL-encoded Base64 JSON value, as often found in cookies.
            let cookie = "eyJyb2xlIjoiYWRtaW4ifQ%3D%3D";

            let result = transform(cookie, "smartDecode", true).unwrap();

            assert_eq!(result.output, r#"{"role":"admin"}"#);
            assert_eq!(result.steps, ["URL", "Base64"]);
        }

        #[test]
        fn smart_decode_leaves_plain_text_unchanged() {
            let result = transform("session expired", "smartDecode", true).unwrap();

            assert_eq!(result.output, "session expired");
            assert!(result.steps.is_empty());
        }

        #[test]
        fn smart_decode_does_not_turn_text_into_binary() {
            // Valid Base64 whose decoded bytes are control characters.
            let result = transform("AAECAwQF", "smartDecode", true).unwrap();

            assert_eq!(result.output, "AAECAwQF");
            assert!(result.steps.is_empty());
        }
    }

    mod detect_encoding {
        use super::*;

        #[test]
        fn names_the_most_likely_encoding() {
            let cases = [
                (
                    "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiJ1c2VyLTQyIn0.c2lnbmF0dXJl",
                    "JWT",
                ),
                ("redirect=%2Faccount%3Ftab%3Dbilling", "URL encoded"),
                ("&lt;script&gt;", "HTML entities"),
                (r"caf\u00e9", "Unicode escapes"),
                ("61646d696e", "Hex"),
                ("YWRtaW4=", "Base64"),
                ("session expired", "Plain text"),
            ];

            for (input, expected) in cases {
                assert_eq!(detect_encoding(input), expected, "{input}");
            }
        }

        #[test]
        fn names_a_hash_digest_before_considering_hex() {
            let empty_input_sha256 =
                "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";

            assert_eq!(
                detect_encoding(empty_input_sha256),
                "SHA-256 candidate (256 bits)"
            );
        }
    }

    mod detect_hash {
        use super::*;

        #[test]
        fn names_the_hash_family_matching_a_digest_length() {
            // Digests of the empty input for each algorithm.
            let cases = [
                ("d41d8cd98f00b204e9800998ecf8427e", "MD5 / NTLM candidate (128 bits)"),
                ("da39a3ee5e6b4b0d3255bfef95601890afd80709", "SHA-1 candidate (160 bits)"),
                (
                    "d14a028c2a3a2bc9476102bb288234c415a2b01f828ea62ac5b3e42f",
                    "SHA-224 candidate (224 bits)",
                ),
                (
                    "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
                    "SHA-256 candidate (256 bits)",
                ),
                (
                    "38b060a751ac96384cd9327eb1b1e36a21fdb71114be07434c0cc7bf63f6e1da274edebfe76f65fbd51ad2f14898b95b",
                    "SHA-384 candidate (384 bits)",
                ),
                (
                    "cf83e1357eefb8bdf1542850d66d8007d620e4050b5715dc83f4a921d36ce9ce47d0d13c5d85f2b0ff8318d2877eec2f63b931bd47417a81a538327af927da3e",
                    "SHA-512 candidate (512 bits)",
                ),
            ];

            for (digest, expected) in cases {
                assert_eq!(detect_hash(digest).as_deref(), Some(expected), "{expected}");
            }
        }

        #[test]
        fn is_none_for_text_that_cannot_be_a_digest() {
            let cases = [
                ("hex of an unknown length", "61646d696e"),
                (
                    "a digest-length value with a non-hex character",
                    "z41d8cd98f00b204e9800998ecf8427e",
                ),
            ];

            for (name, input) in cases {
                assert_eq!(detect_hash(input), None, "{name}");
            }
        }
    }
}
