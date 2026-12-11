use std::{borrow::Cow, io::Read};

use ::http::{
    header, HeaderMap, HeaderName, HeaderValue, Method, Request, Response, StatusCode, Version,
};
use brotli::Decompressor;
use bytes::Bytes;
use flate2::read::{GzDecoder, ZlibDecoder};

use crate::error::{Result, WitnessError};

const MAX_HEADERS: usize = 128;
pub const MAX_MESSAGE_SIZE: usize = 100 * 1024 * 1024;

pub fn parse_request(bytes: &[u8]) -> Result<Option<(Request<Vec<u8>>, usize)>> {
    reject_http2(bytes)?;
    let mut raw_headers = [httparse::EMPTY_HEADER; MAX_HEADERS];
    let mut parsed = httparse::Request::new(&mut raw_headers);
    let header_end = match parsed
        .parse(bytes)
        .map_err(|error| WitnessError::InvalidHttp(error.to_string()))?
    {
        httparse::Status::Complete(length) => length,
        httparse::Status::Partial => return Ok(None),
    };

    let method = parsed
        .method
        .ok_or_else(|| WitnessError::InvalidHttp("missing method".into()))?;
    let path = parsed
        .path
        .ok_or_else(|| WitnessError::InvalidHttp("missing request target".into()))?;
    let version = parsed
        .version
        .ok_or_else(|| WitnessError::InvalidHttp("missing version".into()))?;
    if version != 1 {
        return Err(WitnessError::Http2Unsupported);
    }

    let headers = convert_headers(parsed.headers)?;
    reject_upgrade_headers(&headers)?;
    let Some((body, consumed)) = extract_body(bytes, header_end, &headers)? else {
        return Ok(None);
    };
    let mut builder = Request::builder()
        .method(method)
        .uri(path)
        .version(Version::HTTP_11);
    *builder
        .headers_mut()
        .ok_or_else(|| WitnessError::InvalidHttp("invalid request builder".into()))? = headers;
    let request = builder
        .body(body)
        .map_err(|error| WitnessError::InvalidHttp(error.to_string()))?;
    Ok(Some((request, consumed)))
}

pub(crate) fn parse_replay_request(bytes: &[u8]) -> Result<Option<(Request<Vec<u8>>, usize)>> {
    let normalized = normalize_burp_http2_start_line(bytes);
    let added_length = normalized.len().saturating_sub(bytes.len());
    Ok(parse_request(normalized.as_ref())?
        .map(|(request, consumed)| (request, consumed.saturating_sub(added_length))))
}

pub fn parse_response(bytes: &[u8]) -> Result<Option<(Response<Vec<u8>>, usize)>> {
    parse_response_for_method(bytes, &Method::GET)
}

pub fn parse_response_for_method(
    bytes: &[u8],
    request_method: &Method,
) -> Result<Option<(Response<Vec<u8>>, usize)>> {
    let mut raw_headers = [httparse::EMPTY_HEADER; MAX_HEADERS];
    let mut parsed = httparse::Response::new(&mut raw_headers);
    let header_end = match parsed
        .parse(bytes)
        .map_err(|error| WitnessError::InvalidHttp(error.to_string()))?
    {
        httparse::Status::Complete(length) => length,
        httparse::Status::Partial => return Ok(None),
    };
    if parsed.version != Some(1) {
        return Err(WitnessError::Http2Unsupported);
    }
    let status = parsed
        .code
        .ok_or_else(|| WitnessError::InvalidHttp("missing response status".into()))?;
    let headers = convert_headers(parsed.headers)?;
    let status_code = StatusCode::from_u16(status)
        .map_err(|error| WitnessError::InvalidHttp(error.to_string()))?;
    let (body, consumed) = if request_method == Method::HEAD
        || status_code.is_informational()
        || status_code == StatusCode::NO_CONTENT
        || status_code == StatusCode::NOT_MODIFIED
    {
        (Vec::new(), header_end)
    } else if !is_chunked(&headers) && !headers.contains_key(header::CONTENT_LENGTH) {
        (bytes[header_end..].to_vec(), bytes.len())
    } else {
        let Some(body) = extract_body(bytes, header_end, &headers)? else {
            return Ok(None);
        };
        body
    };
    let mut builder = Response::builder()
        .status(status_code)
        .version(Version::HTTP_11);
    *builder
        .headers_mut()
        .ok_or_else(|| WitnessError::InvalidHttp("invalid response builder".into()))? = headers;
    let response = builder
        .body(body)
        .map_err(|error| WitnessError::InvalidHttp(error.to_string()))?;
    Ok(Some((response, consumed)))
}

pub fn may_complete_message(bytes: &[u8], checked_len: usize) -> bool {
    if checked_len == 0 {
        return true;
    }
    let Some(line_end) = bytes.iter().position(|&byte| byte == b'\n') else {
        return true;
    };
    let mut raw_headers = [httparse::EMPTY_HEADER; MAX_HEADERS];
    let Ok(httparse::Status::Complete((head_length, raw_headers))) =
        httparse::parse_headers(&bytes[line_end + 1..], &mut raw_headers)
    else {
        return true;
    };
    if checked_len < line_end + 1 + head_length {
        return true;
    }
    match convert_headers(raw_headers) {
        Ok(headers) if is_chunked(&headers) => {
            find_bytes(&bytes[checked_len.saturating_sub(3)..], b"\r\n\r\n").is_some()
        }
        _ => true,
    }
}

fn convert_headers(headers: &[httparse::Header<'_>]) -> Result<HeaderMap> {
    let mut result = HeaderMap::new();
    for item in headers {
        let name = HeaderName::from_bytes(item.name.as_bytes())
            .map_err(|error| WitnessError::InvalidHttp(error.to_string()))?;
        let value = HeaderValue::from_bytes(item.value)
            .map_err(|error| WitnessError::InvalidHttp(error.to_string()))?;
        result.append(name, value);
    }
    Ok(result)
}

fn extract_body(
    bytes: &[u8],
    header_end: usize,
    headers: &HeaderMap,
) -> Result<Option<(Vec<u8>, usize)>> {
    if is_chunked(headers) {
        return decode_chunked(&bytes[header_end..])
            .map(|result| result.map(|(body, consumed)| (body, header_end + consumed)));
    }

    let length = content_length(headers)?;
    if length > MAX_MESSAGE_SIZE {
        return Err(WitnessError::InvalidHttp(
            "message body exceeds 100 MiB".into(),
        ));
    }
    if bytes.len() < header_end + length {
        return Ok(None);
    }
    Ok(Some((
        bytes[header_end..header_end + length].to_vec(),
        header_end + length,
    )))
}

fn content_length(headers: &HeaderMap) -> Result<usize> {
    match headers.get(header::CONTENT_LENGTH) {
        Some(value) => value
            .to_str()
            .map_err(|error| WitnessError::InvalidHttp(error.to_string()))?
            .trim()
            .parse()
            .map_err(|_| WitnessError::InvalidHttp("invalid Content-Length".into())),
        None => Ok(0),
    }
}

pub fn serialize_request(request: &Request<Vec<u8>>) -> Vec<u8> {
    let target = request
        .uri()
        .path_and_query()
        .map(|value| value.as_str())
        .unwrap_or("/");
    let mut output = format!("{} {} HTTP/1.1\r\n", request.method(), target).into_bytes();
    if !request.headers().contains_key(header::HOST) {
        if let Some(authority) = request.uri().authority() {
            output.extend_from_slice(b"Host: ");
            output.extend_from_slice(authority.as_str().as_bytes());
            output.extend_from_slice(b"\r\n");
        }
    }
    serialize_headers_and_body(request.headers(), request.body(), &mut output, true);
    output
}

pub fn serialize_response(response: &Response<Vec<u8>>) -> Vec<u8> {
    serialize_response_for_method(response, &Method::GET)
}

pub fn serialize_response_for_method(
    response: &Response<Vec<u8>>,
    request_method: &Method,
) -> Vec<u8> {
    let reason = response.status().canonical_reason().unwrap_or("Unknown");
    let mut output = format!("HTTP/1.1 {} {}\r\n", response.status().as_u16(), reason).into_bytes();
    let permits_body = request_method != Method::HEAD
        && !response.status().is_informational()
        && response.status() != StatusCode::NO_CONTENT
        && response.status() != StatusCode::NOT_MODIFIED;
    serialize_headers_and_body(
        response.headers(),
        response.body(),
        &mut output,
        permits_body,
    );
    output
}

fn serialize_headers_and_body(
    headers: &HeaderMap,
    body: &[u8],
    output: &mut Vec<u8>,
    permits_body: bool,
) {
    let chunked = is_chunked(headers);
    let has_length = headers.contains_key(header::CONTENT_LENGTH);
    for (name, value) in headers {
        if name.as_str().eq_ignore_ascii_case("http2-settings") {
            continue;
        }
        output.extend_from_slice(name.as_str().as_bytes());
        output.extend_from_slice(b": ");
        output.extend_from_slice(value.as_bytes());
        output.extend_from_slice(b"\r\n");
    }
    if permits_body && !chunked && !has_length {
        output.extend_from_slice(format!("Content-Length: {}\r\n", body.len()).as_bytes());
    }
    output.extend_from_slice(b"\r\n");
    if !permits_body {
        return;
    }
    if chunked {
        if !body.is_empty() {
            output.extend_from_slice(format!("{:X}\r\n", body.len()).as_bytes());
            output.extend_from_slice(body);
            output.extend_from_slice(b"\r\n");
        }
        output.extend_from_slice(b"0\r\n\r\n");
    } else {
        output.extend_from_slice(body);
    }
}

pub fn is_keep_alive(headers: &HeaderMap) -> bool {
    !headers
        .get(header::CONNECTION)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.eq_ignore_ascii_case("close"))
}

pub fn is_chunked(headers: &HeaderMap) -> bool {
    headers
        .get(header::TRANSFER_ENCODING)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| {
            value
                .split(',')
                .any(|encoding| encoding.trim().eq_ignore_ascii_case("chunked"))
        })
}

fn decode_chunked(input: &[u8]) -> Result<Option<(Vec<u8>, usize)>> {
    let mut cursor = 0;
    let mut output = Vec::new();
    loop {
        let Some(line_end) = find_bytes(&input[cursor..], b"\r\n") else {
            return Ok(None);
        };
        let size_text = std::str::from_utf8(&input[cursor..cursor + line_end])
            .map_err(|_| WitnessError::InvalidHttp("invalid chunk size".into()))?;
        let size = usize::from_str_radix(size_text.split(';').next().unwrap_or("").trim(), 16)
            .map_err(|_| WitnessError::InvalidHttp("invalid chunk size".into()))?;
        cursor += line_end + 2;
        if size == 0 {
            if input[cursor..].starts_with(b"\r\n") {
                return Ok(Some((output, cursor + 2)));
            }
            let Some(trailer_end) = find_bytes(&input[cursor..], b"\r\n\r\n") else {
                return Ok(None);
            };
            return Ok(Some((output, cursor + trailer_end + 4)));
        }
        if output.len().saturating_add(size) > MAX_MESSAGE_SIZE {
            return Err(WitnessError::InvalidHttp(
                "message body exceeds 100 MiB".into(),
            ));
        }
        if input.len() < cursor + size + 2 {
            return Ok(None);
        }
        output.extend_from_slice(&input[cursor..cursor + size]);
        cursor += size;
        if &input[cursor..cursor + 2] != b"\r\n" {
            return Err(WitnessError::InvalidHttp("chunk missing terminator".into()));
        }
        cursor += 2;
    }
}

pub fn decompress_response(mut response: Response<Vec<u8>>) -> Result<Response<Vec<u8>>> {
    let Some(raw) = response
        .headers()
        .get(header::CONTENT_ENCODING)
        .and_then(|value| value.to_str().ok())
        .map(str::to_ascii_lowercase)
    else {
        return Ok(response);
    };
    let encodings: Vec<String> = raw
        .split(',')
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .map(str::to_string)
        .collect();
    if encodings.is_empty()
        || !encodings
            .iter()
            .all(|encoding| matches!(encoding.as_str(), "gzip" | "deflate" | "br"))
    {
        return Ok(response);
    }
    let mut output = std::mem::take(response.body_mut());
    for encoding in encodings.iter().rev() {
        output = match encoding.as_str() {
            "gzip" => read_decompressed_limited(GzDecoder::new(output.as_slice()))?,
            "deflate" => read_decompressed_limited(ZlibDecoder::new(output.as_slice()))?,
            "br" => read_decompressed_limited(Decompressor::new(output.as_slice(), 4_096))?,
            _ => {
                *response.body_mut() = output;
                return Ok(response);
            }
        };
    }
    *response.body_mut() = output;
    response.headers_mut().remove(header::CONTENT_ENCODING);
    response.headers_mut().remove(header::TRANSFER_ENCODING);
    let length = HeaderValue::from_str(&response.body().len().to_string())
        .map_err(|error| WitnessError::InvalidHttp(error.to_string()))?;
    response
        .headers_mut()
        .insert(header::CONTENT_LENGTH, length);
    Ok(response)
}

fn read_decompressed_limited<R: Read>(mut reader: R) -> Result<Vec<u8>> {
    let mut output = Vec::new();
    let mut buffer = [0_u8; 8 * 1024];
    loop {
        let read = reader.read(&mut buffer)?;
        if read == 0 {
            return Ok(output);
        }
        if output.len().saturating_add(read) > MAX_MESSAGE_SIZE {
            return Err(WitnessError::InvalidHttp(
                "decompressed response exceeds 100 MiB".into(),
            ));
        }
        output.reserve(read);
        output.extend_from_slice(&buffer[..read]);
    }
}

pub fn response_needs_decompression(response: &Response<Vec<u8>>, compression_mode: &str) -> bool {
    let supported_encoding = response
        .headers()
        .get(header::CONTENT_ENCODING)
        .and_then(|value| value.to_str().ok())
        .map(str::to_ascii_lowercase)
        .is_some_and(|raw| {
            let encodings: Vec<&str> = raw
                .split(',')
                .map(str::trim)
                .filter(|part| !part.is_empty())
                .collect();
            !encodings.is_empty()
                && encodings
                    .iter()
                    .all(|encoding| matches!(*encoding, "gzip" | "deflate" | "br"))
        });
    if !supported_encoding {
        return false;
    }

    match compression_mode {
        "decompressAll" => true,
        "decompressText" => response_is_text(response),
        _ => false,
    }
}

pub fn apply_response_compression(
    response: Response<Vec<u8>>,
    compression_mode: &str,
) -> Result<Response<Vec<u8>>> {
    if response_needs_decompression(&response, compression_mode) {
        decompress_response(response)
    } else {
        Ok(response)
    }
}

fn response_is_text(response: &Response<Vec<u8>>) -> bool {
    response
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .map(str::to_ascii_lowercase)
        .is_some_and(|value| {
            value.starts_with("text/")
                || value.contains("json")
                || value.contains("xml")
                || value.contains("javascript")
        })
}

pub fn to_bytes(body: Vec<u8>) -> Bytes {
    Bytes::from(body)
}

fn reject_http2(bytes: &[u8]) -> Result<()> {
    if bytes.starts_with(b"PRI * HTTP/2.0") {
        Err(WitnessError::Http2Unsupported)
    } else {
        Ok(())
    }
}

fn normalize_burp_http2_start_line(bytes: &[u8]) -> Cow<'_, [u8]> {
    let Some(line_end) = bytes.iter().position(|byte| *byte == b'\n') else {
        return Cow::Borrowed(bytes);
    };
    let line_end_without_lf = if line_end > 0 && bytes[line_end - 1] == b'\r' {
        line_end - 1
    } else {
        line_end
    };
    let line = &bytes[..line_end_without_lf];
    let Some(version_start) = line.iter().rposition(|byte| *byte == b' ') else {
        return Cow::Borrowed(bytes);
    };
    let version = &line[version_start + 1..];
    if version != b"HTTP/2" && version != b"HTTP/2.0" {
        return Cow::Borrowed(bytes);
    }

    let mut normalized = Vec::with_capacity(bytes.len() + 2);
    normalized.extend_from_slice(&bytes[..version_start + 1]);
    normalized.extend_from_slice(b"HTTP/1.1");
    normalized.extend_from_slice(&bytes[line_end_without_lf..]);
    Cow::Owned(normalized)
}

fn reject_upgrade_headers(headers: &HeaderMap) -> Result<()> {
    let upgrades_h2 = headers
        .get(header::UPGRADE)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.eq_ignore_ascii_case("h2c"));
    if upgrades_h2 || headers.contains_key("http2-settings") {
        Err(WitnessError::Http2Unsupported)
    } else {
        Ok(())
    }
}

fn find_bytes(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

pub mod base64_bytes {
    use std::fmt;

    use base64::{engine::general_purpose::STANDARD, Engine as _};
    use serde::{de, Deserialize, Deserializer, Serializer};

    #[derive(Debug)]
    pub struct Base64Bytes(pub Vec<u8>);

    impl<'de> Deserialize<'de> for Base64Bytes {
        fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
            deserialize(deserializer).map(Self)
        }
    }

    pub fn serialize<S: Serializer>(bytes: &[u8], serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&STANDARD.encode(bytes))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<u8>, D::Error> {
        deserializer.deserialize_any(BytesVisitor)
    }

    struct BytesVisitor;

    impl<'de> de::Visitor<'de> for BytesVisitor {
        type Value = Vec<u8>;

        fn expecting(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
            formatter.write_str("a base64 string or an array of bytes")
        }

        fn visit_str<E: de::Error>(self, value: &str) -> Result<Vec<u8>, E> {
            STANDARD.decode(value).map_err(E::custom)
        }

        fn visit_bytes<E: de::Error>(self, value: &[u8]) -> Result<Vec<u8>, E> {
            Ok(value.to_vec())
        }

        fn visit_seq<A: de::SeqAccess<'de>>(self, mut seq: A) -> Result<Vec<u8>, A::Error> {
            let mut bytes = Vec::with_capacity(seq.size_hint().unwrap_or(0));
            while let Some(byte) = seq.next_element()? {
                bytes.push(byte);
            }
            Ok(bytes)
        }
    }

    pub mod option {
        use serde::{Deserialize, Deserializer, Serializer};

        use super::Base64Bytes;

        pub fn serialize<S: Serializer>(
            bytes: &Option<Vec<u8>>,
            serializer: S,
        ) -> Result<S::Ok, S::Error> {
            match bytes {
                Some(bytes) => super::serialize(bytes, serializer),
                None => serializer.serialize_none(),
            }
        }

        pub fn deserialize<'de, D: Deserializer<'de>>(
            deserializer: D,
        ) -> Result<Option<Vec<u8>>, D::Error> {
            Ok(Option::<Base64Bytes>::deserialize(deserializer)?.map(|bytes| bytes.0))
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use flate2::{
        write::{GzEncoder, ZlibEncoder},
        Compression,
    };

    use super::*;

    const ORDER_JSON: &[u8] = br#"{"orderId":1042,"status":"shipped"}"#;

    fn gzip(data: &[u8]) -> Vec<u8> {
        let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(data).expect("write gzip input");
        encoder.finish().expect("finish gzip stream")
    }

    fn deflate(data: &[u8]) -> Vec<u8> {
        let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(data).expect("write deflate input");
        encoder.finish().expect("finish deflate stream")
    }

    fn brotli(data: &[u8]) -> Vec<u8> {
        let mut output = Vec::new();
        {
            let mut encoder = brotli::CompressorWriter::new(&mut output, 4_096, 5, 22);
            encoder.write_all(data).expect("write brotli input");
        }
        output
    }

    fn encoded_response(content_type: &str, encoding: &str, body: Vec<u8>) -> Response<Vec<u8>> {
        Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, content_type)
            .header(header::CONTENT_ENCODING, encoding)
            .body(body)
            .expect("build response")
    }

    fn header_lines(raw: &[u8]) -> Vec<String> {
        let head_end = find_bytes(raw, b"\r\n\r\n").expect("message has a header terminator");
        String::from_utf8(raw[..head_end].to_vec())
            .expect("headers are ASCII")
            .split("\r\n")
            .skip(1)
            .map(str::to_ascii_lowercase)
            .collect()
    }

    fn headers(pairs: &[(&'static str, &'static str)]) -> HeaderMap {
        pairs
            .iter()
            .map(|(name, value)| {
                (
                    HeaderName::from_static(name),
                    HeaderValue::from_static(value),
                )
            })
            .collect()
    }

    mod parse_request {
        use super::*;

        #[test]
        fn reads_a_body_framed_by_content_length() {
            let raw = b"POST /api/orders?page=2 HTTP/1.1\r\nHost: example.com\r\nContent-Length: 15\r\n\r\n{\"quantity\":1}\n";

            let (request, consumed) = parse_request(raw).unwrap().unwrap();

            assert_eq!(request.method(), Method::POST);
            assert_eq!(request.uri(), "/api/orders?page=2");
            assert_eq!(request.body(), b"{\"quantity\":1}\n");
            assert_eq!(consumed, raw.len());
        }

        #[test]
        fn waits_for_more_bytes_while_the_headers_are_incomplete() {
            let raw = b"GET /account HTTP/1.1\r\nHost: example.com\r\n";

            assert!(parse_request(raw).unwrap().is_none());
        }

        #[test]
        fn waits_for_more_bytes_while_the_declared_body_is_incomplete() {
            let raw = b"POST /login HTTP/1.1\r\nHost: example.com\r\nContent-Length: 30\r\n\r\nusername=admin";

            assert!(parse_request(raw).unwrap().is_none());
        }

        #[test]
        fn consumes_only_the_first_of_two_pipelined_requests() {
            let first = b"GET /first HTTP/1.1\r\nHost: example.com\r\n\r\n";
            let second = b"GET /second HTTP/1.1\r\nHost: example.com\r\n\r\n";
            let raw = [first.as_slice(), second.as_slice()].concat();

            let (request, consumed) = parse_request(&raw).unwrap().unwrap();

            assert_eq!(request.uri(), "/first");
            assert_eq!(&raw[consumed..], second);
        }

        #[test]
        fn decodes_a_chunked_body_with_chunk_extensions() {
            let raw = b"POST /upload HTTP/1.1\r\nHost: example.com\r\nTransfer-Encoding: chunked\r\n\r\n5;name=part1\r\nhello\r\n6\r\n world\r\n0\r\n\r\n";

            let (request, consumed) = parse_request(raw).unwrap().unwrap();

            assert_eq!(request.body(), b"hello world");
            assert_eq!(consumed, raw.len());
        }

        #[test]
        fn frames_by_chunked_encoding_when_content_length_is_also_present() {
            // A conflicting Content-Length is the classic request smuggling vector;
            // chunked framing must take precedence as RFC 9112 requires.
            let raw = b"POST /transfer HTTP/1.1\r\nHost: example.com\r\nContent-Length: 4\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nabc\r\n0\r\n\r\n";

            let (request, consumed) = parse_request(raw).unwrap().unwrap();

            assert_eq!(request.body(), b"abc");
            assert_eq!(consumed, raw.len());
        }

        #[test]
        fn waits_for_a_declared_body_of_exactly_the_message_limit() {
            let raw = format!(
                "POST /upload HTTP/1.1\r\nHost: example.com\r\nContent-Length: {MAX_MESSAGE_SIZE}\r\n\r\n"
            );

            assert!(parse_request(raw.as_bytes()).unwrap().is_none());
        }

        #[test]
        fn rejects_a_declared_body_larger_than_the_message_limit() {
            let raw = format!(
                "POST /upload HTTP/1.1\r\nHost: example.com\r\nContent-Length: {}\r\n\r\n",
                MAX_MESSAGE_SIZE + 1
            );

            let result = parse_request(raw.as_bytes());

            assert!(matches!(result, Err(WitnessError::InvalidHttp(_))));
        }

        #[test]
        fn rejects_a_chunked_body_that_grows_past_the_message_limit() {
            let raw = format!(
                "POST /upload HTTP/1.1\r\nHost: example.com\r\nTransfer-Encoding: chunked\r\n\r\n{:X}\r\n",
                MAX_MESSAGE_SIZE + 1
            );

            let result = parse_request(raw.as_bytes());

            assert!(matches!(result, Err(WitnessError::InvalidHttp(_))));
        }

        #[test]
        fn rejects_malformed_messages() {
            let cases: [(&str, &[u8]); 6] = [
                (
                    "a non-numeric Content-Length",
                    b"POST / HTTP/1.1\r\nHost: example.com\r\nContent-Length: ten\r\n\r\n",
                ),
                (
                    "a negative Content-Length",
                    b"POST / HTTP/1.1\r\nHost: example.com\r\nContent-Length: -1\r\n\r\n",
                ),
                (
                    "a header line without a colon",
                    b"GET / HTTP/1.1\r\nHost example.com\r\n\r\n",
                ),
                (
                    "a chunk size that is not hexadecimal",
                    b"POST / HTTP/1.1\r\nHost: example.com\r\nTransfer-Encoding: chunked\r\n\r\nzz\r\n",
                ),
                (
                    "a chunk size that overflows",
                    b"POST / HTTP/1.1\r\nHost: example.com\r\nTransfer-Encoding: chunked\r\n\r\nFFFFFFFFFFFFFFFFFFFF\r\n",
                ),
                (
                    "chunk data longer than its declared size",
                    b"POST / HTTP/1.1\r\nHost: example.com\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nabcdef\r\n0\r\n\r\n",
                ),
            ];

            for (name, raw) in cases {
                let result = parse_request(raw);

                assert!(
                    matches!(result, Err(WitnessError::InvalidHttp(_))),
                    "{name}: {result:?}"
                );
            }
        }

        #[test]
        fn rejects_http2_connections() {
            let cases: [(&str, &[u8]); 3] = [
                ("the HTTP/2 connection preface", b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n"),
                (
                    "an h2c upgrade",
                    b"GET / HTTP/1.1\r\nHost: example.com\r\nConnection: Upgrade, HTTP2-Settings\r\nUpgrade: h2c\r\n\r\n",
                ),
                (
                    "an HTTP2-Settings header",
                    b"GET / HTTP/1.1\r\nHost: example.com\r\nHTTP2-Settings: AAMAAABkAAQAAP__\r\n\r\n",
                ),
            ];

            for (name, raw) in cases {
                let result = parse_request(raw);

                assert!(
                    matches!(result, Err(WitnessError::Http2Unsupported)),
                    "{name}: {result:?}"
                );
            }
        }
    }

    mod parse_replay_request {
        use super::*;

        #[test]
        fn accepts_an_http2_start_line_as_copied_from_other_tools() {
            for version in ["HTTP/2", "HTTP/2.0"] {
                let raw = format!("GET /api/profile {version}\r\nHost: example.com\r\n\r\n");

                let (request, consumed) = parse_replay_request(raw.as_bytes()).unwrap().unwrap();

                assert_eq!(request.uri(), "/api/profile", "{version}");
                assert_eq!(consumed, raw.len(), "{version}");
            }
        }
    }

    mod parse_response {
        use super::*;

        #[test]
        fn reads_a_body_framed_by_content_length() {
            let raw =
                b"HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: 5\r\n\r\nhello";

            let (response, consumed) = parse_response(raw).unwrap().unwrap();

            assert_eq!(response.status(), StatusCode::OK);
            assert_eq!(response.body(), b"hello");
            assert_eq!(consumed, raw.len());
        }

        #[test]
        fn reads_to_the_end_of_input_when_the_body_has_no_framing() {
            let raw = b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n<html></html>";

            let (response, consumed) = parse_response(raw).unwrap().unwrap();

            assert_eq!(response.body(), b"<html></html>");
            assert_eq!(consumed, raw.len());
        }

        #[test]
        fn waits_for_more_bytes_until_the_last_chunk_arrives() {
            let raw = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nhello\r\n";

            assert!(parse_response(raw).unwrap().is_none());
        }

        #[test]
        fn leaves_pipelined_bytes_after_a_chunked_body_with_trailers() {
            let next_response = b"HTTP/1.1 304 Not Modified\r\n\r\n";
            let raw = [
                b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5;ext=1\r\nhello\r\n0\r\nServer-Timing: db;dur=12\r\n\r\n".as_slice(),
                next_response.as_slice(),
            ]
            .concat();

            let (response, consumed) = parse_response(&raw).unwrap().unwrap();

            assert_eq!(response.body(), b"hello");
            assert_eq!(&raw[consumed..], next_response);
        }

        #[test]
        fn ignores_the_declared_length_of_statuses_that_have_no_body() {
            for status in [
                "101 Switching Protocols",
                "204 No Content",
                "304 Not Modified",
            ] {
                let head = format!("HTTP/1.1 {status}\r\nContent-Length: 120\r\n\r\n");

                let (response, consumed) = parse_response(head.as_bytes()).unwrap().unwrap();

                assert!(response.body().is_empty(), "{status}");
                assert_eq!(consumed, head.len(), "{status}");
            }
        }

        #[test]
        fn rejects_a_declared_body_larger_than_the_message_limit() {
            let raw = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n",
                MAX_MESSAGE_SIZE + 1
            );

            let result = parse_response(raw.as_bytes());

            assert!(matches!(result, Err(WitnessError::InvalidHttp(_))));
        }

        #[test]
        fn rejects_a_status_line_without_a_valid_code() {
            let result = parse_response(b"HTTP/1.1 OK\r\n\r\n");

            assert!(matches!(result, Err(WitnessError::InvalidHttp(_))));
        }
    }

    mod parse_response_for_method {
        use super::*;

        #[test]
        fn a_head_response_has_no_body_despite_its_content_length() {
            let raw = b"HTTP/1.1 200 OK\r\nContent-Length: 2048\r\n\r\n";

            let (response, consumed) = parse_response_for_method(raw, &Method::HEAD)
                .unwrap()
                .unwrap();

            assert!(response.body().is_empty());
            assert_eq!(consumed, raw.len());
        }
    }

    mod may_complete_message {
        use super::*;

        const CHUNKED_HEAD: &[u8] = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n";

        #[test]
        fn is_true_for_a_message_that_is_not_chunked() {
            let raw = b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nhel";

            assert!(may_complete_message(raw, raw.len() - 1));
        }

        #[test]
        fn is_true_when_the_headers_were_incomplete_at_the_last_check() {
            let raw = [CHUNKED_HEAD, b"5\r\nhello\r\n"].concat();

            assert!(may_complete_message(&raw, CHUNKED_HEAD.len() - 2));
        }

        #[test]
        fn is_false_while_new_chunked_bytes_lack_a_terminator() {
            let raw = [CHUNKED_HEAD, b"5\r\nhello\r\n"].concat();

            assert!(!may_complete_message(&raw, CHUNKED_HEAD.len()));
        }

        #[test]
        fn is_true_when_the_terminator_spans_the_previous_read() {
            let raw = [CHUNKED_HEAD, b"5\r\nhello\r\n0\r\n\r\n"].concat();
            let previous_read_end = raw.len() - 2;

            assert!(may_complete_message(&raw, previous_read_end));
        }
    }

    mod serialize_request {
        use super::*;

        #[test]
        fn round_trips_through_parse_request() {
            let request = Request::builder()
                .method(Method::PUT)
                .uri("/api/users/42?notify=false")
                .header(header::HOST, "api.example.com")
                .header(header::CONTENT_TYPE, "application/json")
                .body(br#"{"role":"editor"}"#.to_vec())
                .unwrap();

            let raw = serialize_request(&request);
            let (parsed, consumed) = parse_request(&raw).unwrap().unwrap();

            assert_eq!(parsed.method(), request.method());
            assert_eq!(parsed.uri(), request.uri());
            assert_eq!(parsed.headers()[header::CONTENT_TYPE], "application/json");
            assert_eq!(parsed.body(), request.body());
            assert_eq!(consumed, raw.len());
        }

        #[test]
        fn writes_an_absolute_target_in_origin_form() {
            let request = Request::builder()
                .uri("https://api.example.com/v1/items?page=2")
                .body(Vec::new())
                .unwrap();

            let raw = serialize_request(&request);

            assert!(raw.starts_with(b"GET /v1/items?page=2 HTTP/1.1\r\n"));
        }

        #[test]
        fn adds_a_host_header_from_the_target_authority() {
            let request = Request::builder()
                .uri("https://api.example.com:8443/v1/items")
                .version(Version::HTTP_2)
                .body(Vec::new())
                .unwrap();

            let raw = serialize_request(&request);

            assert!(header_lines(&raw).contains(&"host: api.example.com:8443".to_string()));
        }

        #[test]
        fn keeps_an_existing_host_header_instead_of_the_target_authority() {
            let request = Request::builder()
                .uri("https://192.0.2.1/v1/items")
                .header(header::HOST, "api.example.com")
                .body(Vec::new())
                .unwrap();

            let raw = serialize_request(&request);

            let hosts: Vec<_> = header_lines(&raw)
                .into_iter()
                .filter(|line| line.starts_with("host:"))
                .collect();
            assert_eq!(hosts, ["host: api.example.com"]);
        }

        #[test]
        fn drops_the_http2_settings_header() {
            let request = Request::builder()
                .uri("/")
                .header(header::HOST, "example.com")
                .header("HTTP2-Settings", "AAMAAABkAAQAAP__")
                .body(Vec::new())
                .unwrap();

            let raw = serialize_request(&request);

            assert!(!header_lines(&raw)
                .iter()
                .any(|line| line.starts_with("http2-settings:")));
        }
    }

    mod serialize_response {
        use super::*;

        #[test]
        fn preserves_a_binary_body_through_parse_response() {
            let png_signature = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0xFF];
            let response = Response::builder()
                .header(header::CONTENT_TYPE, "image/png")
                .body(png_signature.clone())
                .unwrap();

            let raw = serialize_response(&response);
            let (parsed, _) = parse_response(&raw).unwrap().unwrap();

            assert_eq!(parsed.body(), &png_signature);
        }

        #[test]
        fn encodes_the_body_as_chunks_when_the_response_is_chunked() {
            let response = Response::builder()
                .header(header::TRANSFER_ENCODING, "chunked")
                .body(ORDER_JSON.to_vec())
                .unwrap();

            let raw = serialize_response(&response);
            let (parsed, consumed) = parse_response(&raw).unwrap().unwrap();

            assert_eq!(parsed.body(), ORDER_JSON);
            assert_eq!(consumed, raw.len());
            assert!(!header_lines(&raw)
                .iter()
                .any(|line| line.starts_with("content-length:")));
        }

        #[test]
        fn writes_only_the_last_chunk_for_an_empty_chunked_body() {
            let response = Response::builder()
                .header(header::TRANSFER_ENCODING, "chunked")
                .body(Vec::new())
                .unwrap();

            let raw = serialize_response(&response);

            assert!(raw.ends_with(b"\r\n\r\n0\r\n\r\n"));
        }

        #[test]
        fn omits_the_body_and_length_for_statuses_without_a_body() {
            for status in [
                StatusCode::SWITCHING_PROTOCOLS,
                StatusCode::NO_CONTENT,
                StatusCode::NOT_MODIFIED,
            ] {
                let response = Response::builder()
                    .status(status)
                    .body(b"ignored".to_vec())
                    .unwrap();

                let raw = serialize_response(&response);

                assert!(raw.ends_with(b"\r\n\r\n"), "{status}");
                assert!(
                    !header_lines(&raw)
                        .iter()
                        .any(|line| line.starts_with("content-length:")),
                    "{status}"
                );
            }
        }
    }

    mod serialize_response_for_method {
        use super::*;

        #[test]
        fn keeps_the_declared_length_but_omits_the_body_of_a_head_response() {
            let response = Response::builder()
                .header(header::CONTENT_LENGTH, "2048")
                .body(b"ignored".to_vec())
                .unwrap();

            let raw = serialize_response_for_method(&response, &Method::HEAD);

            assert!(header_lines(&raw).contains(&"content-length: 2048".to_string()));
            assert!(raw.ends_with(b"\r\n\r\n"));
        }
    }

    mod decompress_response {
        use super::*;

        #[test]
        fn decodes_each_supported_encoding() {
            let cases = [
                ("gzip", gzip(ORDER_JSON)),
                ("deflate", deflate(ORDER_JSON)),
                ("br", brotli(ORDER_JSON)),
            ];

            for (encoding, body) in cases {
                let response = encoded_response("application/json", encoding, body);

                let decoded = decompress_response(response).unwrap();

                assert_eq!(decoded.body(), ORDER_JSON, "{encoding}");
            }
        }

        #[test]
        fn removes_the_encoding_and_declares_the_decoded_length() {
            let response = encoded_response("application/json", "gzip", gzip(ORDER_JSON));

            let decoded = decompress_response(response).unwrap();

            assert!(!decoded.headers().contains_key(header::CONTENT_ENCODING));
            assert_eq!(
                decoded.headers()[header::CONTENT_LENGTH],
                ORDER_JSON.len().to_string()
            );
        }

        #[test]
        fn undoes_stacked_encodings_in_reverse_order() {
            let response = encoded_response(
                "application/json",
                "deflate, gzip",
                gzip(&deflate(ORDER_JSON)),
            );

            let decoded = decompress_response(response).unwrap();

            assert_eq!(decoded.body(), ORDER_JSON);
        }

        #[test]
        fn leaves_the_response_untouched_when_an_encoding_is_unsupported() {
            let body = gzip(ORDER_JSON);
            let response = encoded_response("application/json", "gzip, zstd", body.clone());

            let result = decompress_response(response).unwrap();

            assert_eq!(result.body(), &body);
            assert_eq!(result.headers()[header::CONTENT_ENCODING], "gzip, zstd");
        }

        #[test]
        fn rejects_a_body_that_is_not_valid_for_its_encoding() {
            let response = encoded_response("application/json", "gzip", ORDER_JSON.to_vec());

            assert!(decompress_response(response).is_err());
        }

        #[test]
        fn rejects_a_body_that_decompresses_past_the_message_limit() {
            let bomb = gzip(&vec![0; MAX_MESSAGE_SIZE + 1]);
            let response = encoded_response("application/octet-stream", "gzip", bomb);

            let result = decompress_response(response);

            assert!(matches!(result, Err(WitnessError::InvalidHttp(_))));
        }
    }

    mod response_needs_decompression {
        use super::*;

        #[test]
        fn follows_the_compression_mode_and_content_type() {
            let cases = [
                ("decompressAll", "image/png", true),
                ("decompressText", "text/html; charset=utf-8", true),
                ("decompressText", "application/json", true),
                ("decompressText", "application/javascript", true),
                ("decompressText", "application/xml", true),
                ("decompressText", "image/png", false),
                ("passThrough", "text/html", false),
            ];

            for (mode, content_type, expected) in cases {
                let response = encoded_response(content_type, "gzip", Vec::new());

                assert_eq!(
                    response_needs_decompression(&response, mode),
                    expected,
                    "{mode} with {content_type}"
                );
            }
        }

        #[test]
        fn is_false_when_the_encoding_is_absent_or_unsupported() {
            let unencoded = Response::builder()
                .header(header::CONTENT_TYPE, "text/html")
                .body(Vec::new())
                .unwrap();
            let unsupported = encoded_response("text/html", "zstd", Vec::new());

            assert!(!response_needs_decompression(&unencoded, "decompressAll"));
            assert!(!response_needs_decompression(&unsupported, "decompressAll"));
        }
    }

    mod apply_response_compression {
        use super::*;

        #[test]
        fn returns_the_encoded_body_when_the_mode_does_not_apply() {
            let body = gzip(ORDER_JSON);
            let response = encoded_response("image/png", "gzip", body.clone());

            let result = apply_response_compression(response, "decompressText").unwrap();

            assert_eq!(result.body(), &body);
        }
    }

    mod is_chunked {
        use super::*;

        #[test]
        fn finds_chunked_anywhere_in_the_transfer_coding_list() {
            let cases = [
                ("chunked", true),
                ("Chunked", true),
                ("gzip, chunked", true),
                ("gzip", false),
            ];

            for (value, expected) in cases {
                let headers = headers(&[("transfer-encoding", value)]);

                assert_eq!(is_chunked(&headers), expected, "{value}");
            }
        }
    }

    mod is_keep_alive {
        use super::*;

        #[test]
        fn is_false_only_when_the_connection_is_closed() {
            assert!(is_keep_alive(&HeaderMap::new()));
            assert!(is_keep_alive(&headers(&[("connection", "keep-alive")])));
            assert!(!is_keep_alive(&headers(&[("connection", "Close")])));
        }
    }

    mod base64_bytes {
        use serde::{Deserialize, Serialize};

        #[derive(Debug, Serialize, Deserialize, PartialEq)]
        struct Message {
            #[serde(with = "crate::http::base64_bytes")]
            raw: Vec<u8>,
            #[serde(default, with = "crate::http::base64_bytes::option")]
            response: Option<Vec<u8>>,
        }

        #[test]
        fn serializes_bytes_as_a_base64_string() {
            let message = Message {
                raw: b"GET /".to_vec(),
                response: None,
            };

            let json = serde_json::to_value(&message).unwrap();

            assert_eq!(json["raw"], "R0VUIC8=");
            assert!(json["response"].is_null());
        }

        #[test]
        fn deserializes_a_base64_string_or_a_legacy_byte_array() {
            let from_base64: Message =
                serde_json::from_str(r#"{"raw":"R0VUIC8=","response":"MjAw"}"#).unwrap();
            let from_array: Message =
                serde_json::from_str(r#"{"raw":[71,69,84,32,47],"response":[50,48,48]}"#).unwrap();

            assert_eq!(from_base64.raw, b"GET /");
            assert_eq!(from_base64, from_array);
        }

        #[test]
        fn rejects_a_string_that_is_not_base64() {
            let result = serde_json::from_str::<Message>(r#"{"raw":"not base64!"}"#);

            assert!(result.is_err());
        }
    }
}
