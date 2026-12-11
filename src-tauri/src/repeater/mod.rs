use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use percent_encoding::percent_decode_str;
use rustls::ClientConfig;
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio_rustls::TlsConnector;
use tokio_util::sync::CancellationToken;

use crate::{
    database::{IdentityInjectionDescriptor, IdentityInjectionType},
    error::{Result, WitnessError},
    http::{
        apply_response_compression, parse_replay_request, parse_response_for_method,
        response_needs_decompression, serialize_request, serialize_response, MAX_MESSAGE_SIZE,
    },
    logging,
    proxy::{send_http2_upstream, upstream},
    state::{TrafficStats, UpstreamProxyConfig},
    tls::CertificateAuthority,
};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RepeaterResponse {
    #[serde(with = "crate::http::base64_bytes")]
    pub raw: Vec<u8>,
    pub status: u16,
    pub duration_ms: u64,
    pub size: usize,
}

pub struct RepeaterRequestStats<'a> {
    pub traffic_stats: Option<&'a TrafficStats>,
    pub timeout_duration: Duration,
    pub tls_config: Option<Arc<ClientConfig>>,
}

#[derive(Default)]
pub struct Repeater;

impl Repeater {
    pub async fn send_request(
        &self,
        raw: Vec<u8>,
        tls: bool,
        injection: Option<IdentityInjectionDescriptor>,
        upstream_proxy: Option<UpstreamProxyConfig>,
        compression_mode: &str,
        cancellation: CancellationToken,
    ) -> Result<RepeaterResponse> {
        self.send_request_with_timeout(
            raw,
            tls,
            injection,
            upstream_proxy,
            compression_mode,
            cancellation,
            Duration::from_secs(30),
        )
        .await
    }

    pub async fn send_request_with_timeout(
        &self,
        raw: Vec<u8>,
        tls: bool,
        injection: Option<IdentityInjectionDescriptor>,
        upstream_proxy: Option<UpstreamProxyConfig>,
        compression_mode: &str,
        cancellation: CancellationToken,
        timeout_duration: Duration,
    ) -> Result<RepeaterResponse> {
        self.send_request_with_stats(
            raw,
            tls,
            injection,
            upstream_proxy,
            compression_mode,
            cancellation,
            RepeaterRequestStats {
                traffic_stats: None,
                timeout_duration,
                tls_config: None,
            },
        )
        .await
    }

    pub async fn send_request_with_stats(
        &self,
        raw: Vec<u8>,
        tls: bool,
        injection: Option<IdentityInjectionDescriptor>,
        upstream_proxy: Option<UpstreamProxyConfig>,
        compression_mode: &str,
        cancellation: CancellationToken,
        request_stats: RepeaterRequestStats<'_>,
    ) -> Result<RepeaterResponse> {
        let _operation = logging::OperationGuard::new("repeater.send_request");
        let (mut request, _) = parse_replay_request(&raw)?
            .ok_or_else(|| WitnessError::InvalidHttp("incomplete repeater request".into()))?;
        let (method, target, header_count, body_bytes) = logging::request_metadata(&request);
        tracing::info!(
            target: "witness_lib::network::repeater",
            phase = "request_received",
            method = %method,
            target = %target,
            header_count,
            body_bytes,
            input_bytes = raw.len(),
            tls_selected = tls,
            "repeater request received"
        );
        if let Some(injection) = injection.as_ref() {
            tracing::debug!(
                target: "witness_lib::network::repeater",
                phase = "identity_injection_started",
                injection_type = ?injection.injection_type,
                key = %injection.injection_key,
                value_configured = !injection.auth_value.is_empty(),
                "repeater identity injection started"
            );
            apply_injection(&mut request, injection)?;
            tracing::debug!(
                target: "witness_lib::network::repeater",
                phase = "identity_injection_completed",
                injection_type = ?injection.injection_type,
                "repeater identity injection completed"
            );
        }
        let host_header = request
            .uri()
            .authority()
            .map(|value| value.as_str())
            .or_else(|| {
                request
                    .headers()
                    .get("host")
                    .and_then(|value| value.to_str().ok())
            })
            .ok_or_else(|| WitnessError::InvalidHttp("request has no Host".into()))?;
        let tls = resolve_tls(&request, tls)?;
        let default_port = if tls { 443 } else { 80 };
        let (host, port) = parse_authority(host_header, default_port)?;
        let request_method = request.method().clone();
        let started = Instant::now();
        request
            .headers_mut()
            .insert("connection", ::http::HeaderValue::from_static("close"));
        let outbound = serialize_request(&request);
        tracing::info!(
            target: "witness_lib::network::repeater",
            phase = "request_prepared",
            host,
            port,
            method = %request_method,
            target = %logging::safe_url(request.uri().to_string().as_str()),
            request_bytes = outbound.len(),
            tls,
            route = if upstream_proxy.is_some() { "upstream_proxy" } else { "direct" },
            "repeater request prepared for upstream"
        );
        if let Some(traffic_stats) = request_stats.traffic_stats {
            traffic_stats.record_processed();
            traffic_stats.record_sent(outbound.len());
        }

        let tls_config = request_stats
            .tls_config
            .clone()
            .unwrap_or_else(CertificateAuthority::client_config);
        let response_result = tokio::select! {
            _ = cancellation.cancelled() => Err(WitnessError::Cancelled),
            result = tokio::time::timeout(request_stats.timeout_duration, async {
                tracing::debug!(
                    target: "witness_lib::network::repeater",
                    phase = "upstream_connect_started",
                    host,
                    port,
                    "repeater upstream connection started"
                );
                let stream = upstream::connect_with_context(
                    upstream_proxy.as_ref(),
                    &host,
                    port,
                    None,
                )
                .await?;
                tracing::debug!(
                    target: "witness_lib::network::repeater",
                    phase = "upstream_connected",
                    host,
                    port,
                    peer = ?stream.peer_addr().ok(),
                    "repeater upstream connection established"
                );
                if tls {
                    let name = rustls::pki_types::ServerName::try_from(host.clone())
                        .map_err(|error| WitnessError::Tls(error.to_string()))?;
                    let mut stream = TlsConnector::from(tls_config)
                        .connect(name, stream).await
                        .map_err(|error| crate::tls::handshake_error(&host, port, &error))?;
                    let alpn = stream
                        .get_ref()
                        .1
                        .alpn_protocol()
                        .map(|protocol| String::from_utf8_lossy(protocol).into_owned())
                        .unwrap_or_else(|| "none".into());
                    tracing::debug!(
                        target: "witness_lib::network::repeater",
                        phase = "upstream_tls_handshake_completed",
                        host,
                        port,
                        alpn = %alpn,
                        "repeater upstream TLS handshake completed"
                    );
                    if alpn == "h2" {
                        tracing::debug!(
                            target: "witness_lib::network::repeater",
                            phase = "upstream_protocol_selected",
                            protocol = "h2",
                            "repeater selected HTTP/2 upstream"
                        );
                        let response = send_http2_upstream(stream, request, &host, port).await?;
                        Ok(serialize_response(&response))
                    } else {
                        tracing::debug!(
                            target: "witness_lib::network::repeater",
                            phase = "upstream_protocol_selected",
                            protocol = "http/1.1",
                            "repeater selected HTTP/1.1 upstream"
                        );
                        stream.write_all(&outbound).await?;
                        tracing::debug!(
                            target: "witness_lib::network::repeater",
                            phase = "request_sent_upstream",
                            protocol = "http/1.1",
                            request_bytes = outbound.len(),
                            "repeater request sent upstream"
                        );
                        read_limited(&mut stream, &request_method).await
                    }
                } else {
                    let mut stream = stream;
                    tracing::debug!(
                        target: "witness_lib::network::repeater",
                        phase = "upstream_protocol_selected",
                        protocol = "http/1.1",
                        "repeater selected HTTP/1.1 upstream"
                    );
                    stream.write_all(&outbound).await?;
                    tracing::debug!(
                        target: "witness_lib::network::repeater",
                        phase = "request_sent_upstream",
                        protocol = "http/1.1",
                        request_bytes = outbound.len(),
                        "repeater request sent upstream"
                    );
                    read_limited(&mut stream, &request_method).await
                }
            }) => match result {
                Ok(result) => result,
                Err(_) => Err(WitnessError::Proxy(
                    "repeater upstream request timed out".into(),
                )),
            },
        };
        let response = match response_result {
            Ok(response) => response,
            Err(error) => {
                tracing::error!(
                    target: "witness_lib::network::repeater",
                    phase = "request_failed",
                    host,
                    port,
                    error = %error,
                    duration_ms = started.elapsed().as_millis() as u64,
                    "repeater request failed"
                );
                return Err(error);
            }
        };
        if let Some(traffic_stats) = request_stats.traffic_stats {
            traffic_stats.record_received(response.len());
        }
        tracing::debug!(
            target: "witness_lib::network::repeater",
            phase = "response_received_upstream",
            host,
            port,
            response_bytes = response.len(),
            "repeater response received upstream"
        );
        let mut headers = [httparse::EMPTY_HEADER; 64];
        let mut parser = httparse::Response::new(&mut headers);
        parser
            .parse(&response)
            .map_err(|error| WitnessError::InvalidHttp(error.to_string()))?;
        let status = parser.code.unwrap_or(0);
        let response = prepare_response(response, &request_method, compression_mode)?;
        tracing::info!(
            target: "witness_lib::network::repeater",
            phase = "request_completed",
            host,
            port,
            status,
            response_bytes = response.len(),
            duration_ms = started.elapsed().as_millis() as u64,
            "repeater request completed"
        );
        Ok(RepeaterResponse {
            size: response.len(),
            raw: response,
            status,
            duration_ms: started.elapsed().as_millis() as u64,
        })
    }
}

fn prepare_response(
    raw: Vec<u8>,
    request_method: &::http::Method,
    compression_mode: &str,
) -> Result<Vec<u8>> {
    if compression_mode == "passThrough" {
        return Ok(raw);
    }
    let response = parse_response_for_method(&raw, request_method)?
        .ok_or_else(|| WitnessError::InvalidHttp("incomplete upstream response".into()))?
        .0;
    if !response_needs_decompression(&response, compression_mode) {
        return Ok(raw);
    }
    Ok(serialize_response(&apply_response_compression(
        response,
        compression_mode,
    )?))
}

fn apply_injection(
    request: &mut ::http::Request<Vec<u8>>,
    descriptor: &IdentityInjectionDescriptor,
) -> Result<()> {
    match descriptor.injection_type {
        IdentityInjectionType::Cookie => apply_cookie_injection(request, descriptor),
        IdentityInjectionType::Header => apply_header_injection(request, descriptor),
        IdentityInjectionType::QueryParameter => apply_query_injection(request, descriptor),
    }
}

fn apply_cookie_injection(
    request: &mut ::http::Request<Vec<u8>>,
    descriptor: &IdentityInjectionDescriptor,
) -> Result<()> {
    let key = descriptor.injection_key.as_str();
    if key.is_empty()
        || key
            .bytes()
            .any(|byte| byte.is_ascii_whitespace() || matches!(byte, b';' | b'=' | b','))
    {
        return Err(WitnessError::InvalidHttp(
            "invalid injected cookie key".into(),
        ));
    }
    let mut cookies = Vec::new();
    for value in request.headers().get_all(::http::header::COOKIE).iter() {
        let value = value
            .to_str()
            .map_err(|_| WitnessError::InvalidHttp("invalid Cookie header".into()))?;
        for part in value.split(';') {
            let part = part.trim();
            let configured_cookie = part
                .split_once('=')
                .is_some_and(|(name, _)| name.trim() == key);
            if !part.is_empty() && !configured_cookie {
                cookies.push(part.to_owned());
            }
        }
    }
    if !descriptor.auth_value.is_empty() {
        cookies.push(format!("{key}={}", descriptor.auth_value));
    }
    request.headers_mut().remove(::http::header::COOKIE);
    if !cookies.is_empty() {
        let value = ::http::HeaderValue::from_str(&cookies.join("; "))
            .map_err(|_| WitnessError::InvalidHttp("invalid injected cookie value".into()))?;
        request.headers_mut().insert(::http::header::COOKIE, value);
    }
    Ok(())
}

fn apply_header_injection(
    request: &mut ::http::Request<Vec<u8>>,
    descriptor: &IdentityInjectionDescriptor,
) -> Result<()> {
    let header = ::http::header::HeaderName::from_bytes(descriptor.injection_key.as_bytes())
        .map_err(|_| WitnessError::InvalidHttp("invalid injected header name".into()))?;
    request.headers_mut().remove(&header);
    if !descriptor.auth_value.is_empty() {
        let value = ::http::HeaderValue::from_str(&descriptor.auth_value)
            .map_err(|_| WitnessError::InvalidHttp("invalid injected header value".into()))?;
        request.headers_mut().insert(header, value);
    }
    Ok(())
}

fn apply_query_injection(
    request: &mut ::http::Request<Vec<u8>>,
    descriptor: &IdentityInjectionDescriptor,
) -> Result<()> {
    if descriptor.injection_key.is_empty()
        || descriptor.injection_key.contains('\r')
        || descriptor.injection_key.contains('\n')
    {
        return Err(WitnessError::InvalidHttp(
            "invalid injected query parameter key".into(),
        ));
    }
    let uri = request.uri();
    let mut parameters = uri
        .query()
        .unwrap_or_default()
        .split('&')
        .filter(|pair| !pair.is_empty())
        .filter(|pair| !query_parameter_matches(pair, &descriptor.injection_key))
        .map(str::to_owned)
        .collect::<Vec<_>>();
    if !descriptor.auth_value.is_empty() {
        parameters.push(format!(
            "{}={}",
            encode_query_component(&descriptor.injection_key),
            encode_query_component(&descriptor.auth_value),
        ));
    }
    let mut target = match (uri.scheme_str(), uri.authority()) {
        (Some(scheme), Some(authority)) => format!("{scheme}://{authority}{}", uri.path()),
        _ => uri.path().to_owned(),
    };
    if !parameters.is_empty() {
        target.push('?');
        target.push_str(&parameters.join("&"));
    }
    *request.uri_mut() = target
        .parse()
        .map_err(|_| WitnessError::InvalidHttp("could not update request URI".into()))?;
    Ok(())
}

fn query_parameter_matches(pair: &str, key: &str) -> bool {
    let name = pair.split_once('=').map_or(pair, |(name, _)| name);
    percent_decode_str(name)
        .decode_utf8()
        .is_ok_and(|name| name == key)
}

fn encode_query_component(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        let ch = byte as char;
        if ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.' | '~') {
            out.push(ch);
        } else if ch == ' ' {
            out.push('+');
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

fn resolve_tls(request: &::http::Request<Vec<u8>>, selected_tls: bool) -> Result<bool> {
    match request.uri().scheme_str() {
        Some("https") => Ok(true),
        Some("http") => Ok(false),
        Some(scheme) => Err(WitnessError::InvalidHttp(format!(
            "unsupported repeater URL scheme: {scheme}"
        ))),
        None => Ok(selected_tls),
    }
}

fn parse_authority(authority: &str, default_port: u16) -> Result<(String, u16)> {
    crate::proxy::split_host_port(authority, default_port).map_err(|error| {
        let message = error.to_string();
        if message.contains("port") {
            WitnessError::InvalidHttp("invalid repeater port".into())
        } else {
            error
        }
    })
}

#[derive(Clone, Copy)]
enum ResponseFraming {
    Interim { end: usize },
    NoBody { end: usize },
    ContentLength { total: usize },
    Chunked,
    UntilEof,
}

fn response_framing(
    bytes: &[u8],
    request_method: &::http::Method,
) -> Result<Option<ResponseFraming>> {
    let mut raw_headers = [httparse::EMPTY_HEADER; 128];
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
    if (100..=199).contains(&status) && status != 101 {
        return Ok(Some(ResponseFraming::Interim { end: header_end }));
    }
    if request_method == ::http::Method::HEAD || status == 101 || status == 204 || status == 304 {
        return Ok(Some(ResponseFraming::NoBody { end: header_end }));
    }

    let mut chunked = false;
    let mut content_length = None;
    for header in parsed.headers.iter() {
        if header.name.eq_ignore_ascii_case("transfer-encoding") {
            let value = std::str::from_utf8(header.value)
                .map_err(|error| WitnessError::InvalidHttp(error.to_string()))?;
            chunked = value
                .split(',')
                .any(|encoding| encoding.trim().eq_ignore_ascii_case("chunked"));
        } else if header.name.eq_ignore_ascii_case("content-length") && content_length.is_none() {
            let value = std::str::from_utf8(header.value)
                .map_err(|error| WitnessError::InvalidHttp(error.to_string()))?;
            content_length = Some(
                value
                    .trim()
                    .parse::<usize>()
                    .map_err(|_| WitnessError::InvalidHttp("invalid Content-Length".into()))?,
            );
        }
    }

    if chunked {
        return Ok(Some(ResponseFraming::Chunked));
    }
    if let Some(length) = content_length {
        let total = header_end
            .checked_add(length)
            .ok_or_else(|| WitnessError::InvalidHttp("response is too large".into()))?;
        if total > MAX_MESSAGE_SIZE {
            return Err(WitnessError::InvalidHttp("message exceeds 100 MiB".into()));
        }
        return Ok(Some(ResponseFraming::ContentLength { total }));
    }
    Ok(Some(ResponseFraming::UntilEof))
}

async fn read_limited<R: AsyncReadExt + Unpin>(
    stream: &mut R,
    request_method: &::http::Method,
) -> Result<Vec<u8>> {
    let mut response = Vec::new();
    let mut framing = None;
    let mut buffer = [0_u8; 8 * 1024];
    let mut checked_len: usize = 0;

    loop {
        if framing.is_none() {
            framing = response_framing(&response, request_method)?;
        }
        if let Some(current) = framing {
            match current {
                ResponseFraming::Interim { end } => {
                    response.drain(..end);
                    framing = None;
                    checked_len = 0;
                    continue;
                }
                ResponseFraming::NoBody { end } if response.len() >= end => {
                    return Ok(response[..end].to_vec());
                }
                ResponseFraming::ContentLength { total } if response.len() >= total => {
                    return Ok(response[..total].to_vec());
                }
                ResponseFraming::Chunked => {
                    let since_last = &response[checked_len.saturating_sub(3)..];
                    if since_last.windows(4).any(|window| window == b"\r\n\r\n") {
                        if let Some((_, consumed)) =
                            parse_response_for_method(&response, request_method)?
                        {
                            return Ok(response[..consumed].to_vec());
                        }
                    }
                }
                ResponseFraming::UntilEof
                | ResponseFraming::NoBody { .. }
                | ResponseFraming::ContentLength { .. } => {}
            }
        }

        if response.len() >= MAX_MESSAGE_SIZE {
            return Err(WitnessError::InvalidHttp("message exceeds 100 MiB".into()));
        }
        checked_len = response.len();
        let remaining = MAX_MESSAGE_SIZE - response.len();
        let read_size = remaining.min(buffer.len());
        let read = stream.read(&mut buffer[..read_size]).await?;
        if read == 0 {
            return match framing {
                Some(ResponseFraming::UntilEof) => Ok(response),
                Some(ResponseFraming::NoBody { end }) if response.len() >= end => {
                    Ok(response[..end].to_vec())
                }
                Some(ResponseFraming::ContentLength { total }) if response.len() >= total => {
                    Ok(response[..total].to_vec())
                }
                _ => Err(WitnessError::InvalidHttp(
                    "incomplete upstream response".into(),
                )),
            };
        }
        response.extend_from_slice(&buffer[..read]);
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use flate2::{write::GzEncoder, Compression};
    use tokio::{net::TcpListener, task::JoinHandle};

    use super::*;
    use crate::{error::WitnessError, http::parse_request};

    /// Upper bound for a send so that a framing regression fails the test instead of
    /// hanging it. Passing tests finish long before it.
    const SEND_DEADLINE: Duration = Duration::from_secs(10);

    const OK_RESPONSE: &[u8] = b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok";

    enum Reply {
        /// Writes the response, then closes the connection.
        ThenClose(Vec<u8>),
        /// Writes the response, then keeps the connection open until the client
        /// closes it, so the repeater must find the end from the response framing.
        ThenHold(Vec<u8>),
        /// Reads the request and never answers.
        Never,
    }

    /// Starts a plain HTTP target that serves one connection and resolves to the
    /// raw request it received.
    async fn spawn_target(reply: Reply) -> (u16, JoinHandle<Vec<u8>>) {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind test target");
        let port = listener.local_addr().expect("target address").port();
        let handle = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.expect("accept connection");
            let request = read_request(&mut stream).await;
            match reply {
                Reply::ThenClose(response) => {
                    stream.write_all(&response).await.expect("write response");
                }
                Reply::ThenHold(response) => {
                    stream.write_all(&response).await.expect("write response");
                    wait_for_client_close(&mut stream).await;
                }
                Reply::Never => wait_for_client_close(&mut stream).await,
            }
            request
        });
        (port, handle)
    }

    async fn read_request<S: AsyncReadExt + Unpin>(stream: &mut S) -> Vec<u8> {
        let mut request = Vec::new();
        let mut buffer = [0_u8; 4_096];
        while !matches!(parse_request(&request), Ok(Some(_))) {
            let read = stream.read(&mut buffer).await.expect("read request");
            if read == 0 {
                break;
            }
            request.extend_from_slice(&buffer[..read]);
        }
        request
    }

    async fn wait_for_client_close<S: AsyncReadExt + Unpin>(stream: &mut S) {
        let mut buffer = [0_u8; 1_024];
        while matches!(stream.read(&mut buffer).await, Ok(read) if read > 0) {}
    }

    async fn send(raw: String, tls: bool) -> Result<RepeaterResponse> {
        send_with(raw, tls, None, "passThrough").await
    }

    async fn send_with(
        raw: String,
        tls: bool,
        injection: Option<IdentityInjectionDescriptor>,
        compression_mode: &str,
    ) -> Result<RepeaterResponse> {
        Repeater
            .send_request_with_timeout(
                raw.into_bytes(),
                tls,
                injection,
                None,
                compression_mode,
                CancellationToken::new(),
                SEND_DEADLINE,
            )
            .await
    }

    async fn received_request(handle: JoinHandle<Vec<u8>>) -> ::http::Request<Vec<u8>> {
        let raw = handle.await.expect("target task");
        parse_request(&raw)
            .expect("target received valid HTTP")
            .expect("target received a complete request")
            .0
    }

    fn get(path: &str, port: u16) -> String {
        format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n")
    }

    fn gzip(data: &[u8]) -> Vec<u8> {
        let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(data).expect("write gzip input");
        encoder.finish().expect("finish gzip stream")
    }

    mod forwarding {
        use super::*;

        #[tokio::test]
        async fn returns_the_upstream_status_and_raw_response() {
            let upstream =
                b"HTTP/1.1 201 Created\r\nLocation: /api/orders/7\r\nContent-Length: 0\r\n\r\n";
            let (port, _) = spawn_target(Reply::ThenClose(upstream.to_vec())).await;

            let response = send(get("/api/orders", port), false).await.unwrap();

            assert_eq!(response.status, 201);
            assert_eq!(response.raw, upstream);
            assert_eq!(response.size, upstream.len());
        }

        #[tokio::test]
        async fn asks_the_upstream_to_close_the_connection() {
            let (port, received) = spawn_target(Reply::ThenClose(OK_RESPONSE.to_vec())).await;
            let raw = format!(
                "GET / HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: keep-alive\r\n\r\n"
            );

            send(raw, false).await.unwrap();

            let request = received_request(received).await;
            assert_eq!(request.headers()["connection"], "close");
        }

        #[tokio::test]
        async fn sends_an_http2_formatted_request_as_http1() {
            let (port, received) = spawn_target(Reply::ThenClose(OK_RESPONSE.to_vec())).await;
            let raw = format!("GET /api/profile HTTP/2\r\nHost: 127.0.0.1:{port}\r\n\r\n");

            send(raw, false).await.unwrap();

            let raw_request = received.await.unwrap();
            assert!(raw_request.starts_with(b"GET /api/profile HTTP/1.1\r\n"));
        }

        #[tokio::test]
        async fn an_http_url_overrides_the_selected_tls_transport() {
            let (port, _) = spawn_target(Reply::ThenClose(OK_RESPONSE.to_vec())).await;
            let raw = get(&format!("http://127.0.0.1:{port}/health"), port);

            let response = send(raw, true).await.unwrap();

            assert_eq!(response.status, 200);
        }

        #[tokio::test]
        async fn records_sent_and_received_bytes() {
            let (port, received) = spawn_target(Reply::ThenClose(OK_RESPONSE.to_vec())).await;
            let stats = TrafficStats::default();

            Repeater
                .send_request_with_stats(
                    get("/", port).into_bytes(),
                    false,
                    None,
                    None,
                    "passThrough",
                    CancellationToken::new(),
                    RepeaterRequestStats {
                        traffic_stats: Some(&stats),
                        timeout_duration: SEND_DEADLINE,
                        tls_config: None,
                    },
                )
                .await
                .unwrap();

            let sent = received.await.unwrap();
            let snapshot = stats.snapshot();
            assert_eq!(snapshot.requests_processed, 1);
            assert_eq!(snapshot.bytes_sent, sent.len() as u64);
            assert_eq!(snapshot.bytes_received, OK_RESPONSE.len() as u64);
        }

        #[tokio::test]
        async fn stops_waiting_when_cancelled() {
            let (port, _) = spawn_target(Reply::Never).await;
            let cancellation = CancellationToken::new();
            cancellation.cancel();

            let result = Repeater
                .send_request_with_timeout(
                    get("/", port).into_bytes(),
                    false,
                    None,
                    None,
                    "passThrough",
                    cancellation,
                    SEND_DEADLINE,
                )
                .await;

            assert!(matches!(result, Err(WitnessError::Cancelled)));
        }
    }

    mod request_validation {
        use super::*;

        // Every case names a loopback host, so a validation regression surfaces as a
        // connection error rather than traffic to a real address.
        #[tokio::test]
        async fn rejects_requests_it_cannot_route() {
            let cases = [
                ("no Host header", "GET /status HTTP/1.1\r\n\r\n"),
                (
                    "an incomplete body",
                    "POST /login HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Length: 30\r\n\r\nuser",
                ),
                (
                    "an unsupported scheme",
                    "GET ftp://127.0.0.1/file HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n",
                ),
                (
                    "a port out of range",
                    "GET / HTTP/1.1\r\nHost: 127.0.0.1:65536\r\n\r\n",
                ),
            ];

            for (name, raw) in cases {
                let result = send(raw.to_string(), false).await;

                assert!(
                    matches!(result, Err(WitnessError::InvalidHttp(_))),
                    "{name}: {result:?}"
                );
            }
        }
    }

    mod response_framing {
        use super::*;

        #[tokio::test]
        async fn returns_once_the_declared_body_arrives() {
            let upstream = b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nhello";
            let (port, _) = spawn_target(Reply::ThenHold(upstream.to_vec())).await;

            let response = send(get("/", port), false).await.unwrap();

            assert_eq!(response.raw, upstream);
        }

        #[tokio::test]
        async fn returns_at_the_last_chunk_of_a_chunked_body() {
            let upstream =
                b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nhello\r\n0\r\n\r\n";
            let (port, _) = spawn_target(Reply::ThenHold(upstream.to_vec())).await;

            let response = send(get("/", port), false).await.unwrap();

            assert_eq!(response.raw, upstream);
        }

        #[tokio::test]
        async fn returns_after_the_headers_of_a_head_response() {
            let upstream = b"HTTP/1.1 200 OK\r\nContent-Length: 2048\r\n\r\n";
            let (port, _) = spawn_target(Reply::ThenHold(upstream.to_vec())).await;
            let raw = format!("HEAD /report.pdf HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n");

            let response = send(raw, false).await.unwrap();

            assert_eq!(response.raw, upstream);
        }

        #[tokio::test]
        async fn treats_switching_protocols_as_the_final_response() {
            let handshake =
                b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\r\n";
            let first_frame = [0x81, 0x02, b'h', b'i'];
            let (port, _) = spawn_target(Reply::ThenHold(
                [handshake.as_slice(), &first_frame].concat(),
            ))
            .await;

            let response = send(get("/socket", port), false).await.unwrap();

            assert_eq!(response.status, 101);
            assert_eq!(response.raw, handshake);
        }

        #[tokio::test]
        async fn skips_interim_responses_before_the_final_one() {
            let interim = b"HTTP/1.1 100 Continue\r\n\r\nHTTP/1.1 103 Early Hints\r\nLink: </app.css>; rel=preload\r\n\r\n";
            let (port, _) =
                spawn_target(Reply::ThenHold([interim.as_slice(), OK_RESPONSE].concat())).await;

            let response = send(get("/", port), false).await.unwrap();

            assert_eq!(response.status, 200);
            assert_eq!(response.raw, OK_RESPONSE);
        }

        #[tokio::test]
        async fn reads_an_unframed_body_until_the_connection_closes() {
            let upstream =
                b"HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\n\r\nstreamed until close";
            let (port, _) = spawn_target(Reply::ThenClose(upstream.to_vec())).await;

            let response = send(get("/", port), false).await.unwrap();

            assert_eq!(response.raw, upstream);
        }

        #[tokio::test]
        async fn fails_when_the_connection_closes_before_the_declared_body() {
            let truncated = b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\npartial";
            let (port, _) = spawn_target(Reply::ThenClose(truncated.to_vec())).await;

            let result = send(get("/", port), false).await;

            assert!(matches!(result, Err(WitnessError::InvalidHttp(_))));
        }
    }

    mod compression {
        use super::*;

        const BODY: &[u8] = br#"{"items":[],"total":0}"#;

        fn gzip_response() -> Vec<u8> {
            let compressed = gzip(BODY);
            let head = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Encoding: gzip\r\nContent-Length: {}\r\n\r\n",
                compressed.len()
            );
            [head.into_bytes(), compressed].concat()
        }

        #[tokio::test]
        async fn decodes_the_body_when_decompression_applies() {
            let (port, _) = spawn_target(Reply::ThenClose(gzip_response())).await;

            let response = send_with(get("/", port), false, None, "decompressAll")
                .await
                .unwrap();

            let (parsed, _) = crate::http::parse_response(&response.raw).unwrap().unwrap();
            assert_eq!(parsed.body(), BODY);
            assert!(!parsed.headers().contains_key("content-encoding"));
        }

        #[tokio::test]
        async fn returns_the_upstream_bytes_unchanged_in_pass_through_mode() {
            let upstream = gzip_response();
            let (port, _) = spawn_target(Reply::ThenClose(upstream.clone())).await;

            let response = send_with(get("/", port), false, None, "passThrough")
                .await
                .unwrap();

            assert_eq!(response.raw, upstream);
        }
    }

    mod identity_injection {
        use super::*;

        fn injection(
            injection_type: IdentityInjectionType,
            key: &str,
            value: &str,
        ) -> IdentityInjectionDescriptor {
            IdentityInjectionDescriptor {
                injection_type,
                injection_key: key.into(),
                auth_value: value.into(),
            }
        }

        async fn forwarded(
            target: &str,
            headers: &str,
            injection: IdentityInjectionDescriptor,
        ) -> ::http::Request<Vec<u8>> {
            let (port, received) = spawn_target(Reply::ThenClose(OK_RESPONSE.to_vec())).await;
            let raw = format!("GET {target} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n{headers}\r\n");

            send_with(raw, false, Some(injection), "passThrough")
                .await
                .expect("send request");

            received_request(received).await
        }

        fn header_values(request: &::http::Request<Vec<u8>>, name: &str) -> Vec<String> {
            request
                .headers()
                .get_all(name)
                .iter()
                .map(|value| value.to_str().unwrap().to_string())
                .collect()
        }

        #[tokio::test]
        async fn a_header_identity_replaces_the_existing_header() {
            let identity = injection(
                IdentityInjectionType::Header,
                "Authorization",
                "Bearer current-token",
            );

            let request = forwarded("/", "Authorization: Bearer expired-token\r\n", identity).await;

            assert_eq!(
                header_values(&request, "authorization"),
                ["Bearer current-token"]
            );
        }

        #[tokio::test]
        async fn a_header_identity_without_a_value_removes_the_header() {
            let identity = injection(IdentityInjectionType::Header, "Authorization", "");

            let request = forwarded("/", "Authorization: Bearer expired-token\r\n", identity).await;

            assert!(!request.headers().contains_key("authorization"));
        }

        #[tokio::test]
        async fn a_cookie_identity_replaces_only_its_own_cookie() {
            let identity = injection(IdentityInjectionType::Cookie, "session", "current");

            let request = forwarded(
                "/",
                "Cookie: theme=dark; session=expired\r\nCookie: locale=en\r\n",
                identity,
            )
            .await;

            assert_eq!(
                header_values(&request, "cookie"),
                ["theme=dark; locale=en; session=current"]
            );
        }

        #[tokio::test]
        async fn a_query_identity_replaces_the_parameter_with_an_encoded_value() {
            let identity = injection(IdentityInjectionType::QueryParameter, "api_key", "k/1 2");

            let request = forwarded("/api/orders?api_key=old&page=2", "", identity).await;

            assert_eq!(request.uri(), "/api/orders?page=2&api_key=k%2F1+2");
        }

        #[tokio::test]
        async fn rejects_keys_that_would_corrupt_the_request() {
            let cases = [
                ("an empty cookie name", IdentityInjectionType::Cookie, ""),
                (
                    "a cookie name with a separator",
                    IdentityInjectionType::Cookie,
                    "session; admin",
                ),
                (
                    "a header name with a space",
                    IdentityInjectionType::Header,
                    "X Api Key",
                ),
                (
                    "a query name with a line break",
                    IdentityInjectionType::QueryParameter,
                    "token\r\nX-Injected: 1",
                ),
            ];

            for (name, injection_type, key) in cases {
                let (port, _) = spawn_target(Reply::ThenClose(OK_RESPONSE.to_vec())).await;

                let identity = injection(injection_type, key, "value");

                let result = send_with(get("/", port), false, Some(identity), "passThrough").await;

                assert!(
                    matches!(result, Err(WitnessError::InvalidHttp(_))),
                    "{name}: {result:?}"
                );
            }
        }
    }

    mod tls {
        use super::*;

        struct TlsTarget {
            port: u16,
            authority: Arc<CertificateAuthority>,
            _directory: tempfile::TempDir,
        }

        /// Starts an HTTPS target whose certificate is issued by a freshly generated
        /// authority that no system trust store knows about.
        async fn spawn_tls_target() -> TlsTarget {
            crate::tls::ensure_crypto_provider();
            let directory = tempfile::tempdir().expect("create authority directory");
            let authority =
                CertificateAuthority::load_or_create(directory.path()).expect("create authority");
            let mut server_config = authority
                .server_config_for_host("127.0.0.1")
                .expect("issue server certificate")
                .as_ref()
                .clone();
            server_config.alpn_protocols = vec![b"http/1.1".to_vec()];
            let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(server_config));
            let listener = TcpListener::bind("127.0.0.1:0")
                .await
                .expect("bind test target");
            let port = listener.local_addr().expect("target address").port();
            tokio::spawn(async move {
                let (stream, _) = listener.accept().await.expect("accept connection");
                let Ok(mut stream) = acceptor.accept(stream).await else {
                    return;
                };
                read_request(&mut stream).await;
                let _ = stream.write_all(OK_RESPONSE).await;
                let _ = stream.shutdown().await;
            });
            TlsTarget {
                port,
                authority,
                _directory: directory,
            }
        }

        async fn send_tls(
            target: &TlsTarget,
            selected_tls: bool,
            tls_config: Option<Arc<ClientConfig>>,
        ) -> Result<RepeaterResponse> {
            let port = target.port;
            let raw = format!(
                "GET https://127.0.0.1:{port}/account HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n"
            );
            Repeater
                .send_request_with_stats(
                    raw.into_bytes(),
                    selected_tls,
                    None,
                    None,
                    "passThrough",
                    CancellationToken::new(),
                    RepeaterRequestStats {
                        traffic_stats: None,
                        timeout_duration: SEND_DEADLINE,
                        tls_config,
                    },
                )
                .await
        }

        #[tokio::test]
        async fn rejects_a_certificate_from_an_untrusted_authority_by_default() {
            let target = spawn_tls_target().await;

            let result = send_tls(&target, true, None).await;

            let Err(WitnessError::Tls(message)) = result else {
                panic!("expected a TLS error, got {result:?}");
            };
            assert!(
                message.contains(&format!("127.0.0.1:{}", target.port)),
                "{message}"
            );
            assert!(
                message.contains("Ignore upstream certificate errors"),
                "{message}"
            );
        }

        #[tokio::test]
        async fn trusts_a_certificate_issued_by_a_configured_root() {
            let target = spawn_tls_target().await;
            let mut roots = rustls::RootCertStore::empty();
            roots.add(target.authority.ca_der()).expect("add test root");
            let mut config = ClientConfig::builder()
                .with_root_certificates(roots)
                .with_no_client_auth();
            config.alpn_protocols = vec![b"http/1.1".to_vec()];

            let response = send_tls(&target, true, Some(Arc::new(config)))
                .await
                .unwrap();

            assert_eq!(response.raw, OK_RESPONSE);
        }

        #[tokio::test]
        async fn accepts_an_untrusted_certificate_when_errors_are_ignored() {
            let target = spawn_tls_target().await;

            let response = send_tls(
                &target,
                true,
                Some(CertificateAuthority::upstream_client_config(true)),
            )
            .await
            .unwrap();

            assert_eq!(response.raw, OK_RESPONSE);
        }

        #[tokio::test]
        async fn an_https_url_uses_tls_even_when_plain_transport_is_selected() {
            let target = spawn_tls_target().await;

            let response = send_tls(
                &target,
                false,
                Some(CertificateAuthority::upstream_client_config(true)),
            )
            .await
            .unwrap();

            assert_eq!(response.raw, OK_RESPONSE);
        }
    }
}
