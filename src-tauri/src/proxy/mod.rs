use std::{
    collections::{HashMap, HashSet},
    future::poll_fn,
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    pin::Pin,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex, OnceLock,
    },
    task::{Context, Poll},
    time::Instant,
};

use ::http::{header, HeaderValue, Request, Response, StatusCode};
use bytes::{Buf, Bytes};
use percent_encoding::percent_decode_str;
use tokio::task::JoinSet;
use tokio::{
    io::{copy_bidirectional, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadBuf},
    net::{TcpListener, TcpStream},
    time::timeout,
};
use tokio_rustls::{TlsAcceptor, TlsConnector};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

mod interception;
pub mod match_replace;
pub mod upstream;
pub use interception::{InterceptionManager, InterceptionResolution};

use crate::{
    error::{Result, WitnessError},
    event_bus::{Event, ForwardEvent, ProxyEvent},
    http::{
        apply_response_compression, is_chunked, is_keep_alive, may_complete_message, parse_request,
        parse_response_for_method, serialize_request, serialize_response,
        serialize_response_for_method, MAX_MESSAGE_SIZE,
    },
    logging,
    state::{AppState, InterceptionRule},
    tls::{CertificateAuthority, CertificateStatus},
};

const BAD_REQUEST: &[u8] =
    b"HTTP/1.1 400 Bad Request\r\nConnection: close\r\nContent-Length: 11\r\n\r\nBad Request";
const BAD_GATEWAY: &[u8] =
    b"HTTP/1.1 502 Bad Gateway\r\nConnection: close\r\nContent-Length: 11\r\n\r\nBad Gateway";
const GATEWAY_TIMEOUT: &[u8] = b"HTTP/1.1 504 Gateway Timeout\r\nConnection: close\r\nContent-Length: 15\r\n\r\nGateway Timeout";

const CLIENT_IDLE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(120);
const CLIENT_TLS_HANDSHAKE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(15);

pub const MAX_REGEX_LEN: usize = 512;

static INTERCEPTION_REGEX_CACHE: OnceLock<Mutex<HashMap<String, regex::Regex>>> = OnceLock::new();

fn interception_regex_cache() -> &'static Mutex<HashMap<String, regex::Regex>> {
    INTERCEPTION_REGEX_CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn cached_interception_regex(condition: &str) -> Option<regex::Regex> {
    if condition.len() > MAX_REGEX_LEN {
        tracing::warn!(
            target: "witness_lib::network::interception",
            condition_len = condition.len(),
            max_len = MAX_REGEX_LEN,
            "interception regex too long; treating as no-match"
        );
        return None;
    }
    if let Ok(cache) = interception_regex_cache().lock() {
        if let Some(regex) = cache.get(condition) {
            return Some(regex.clone());
        }
    }
    let compiled = regex::RegexBuilder::new(condition)
        .case_insensitive(true)
        .build()
        .ok()?;
    if let Ok(mut cache) = interception_regex_cache().lock() {
        if cache.len() < 512 {
            cache.insert(condition.to_owned(), compiled.clone());
        }
    }
    Some(compiled)
}

#[derive(Debug, Clone)]
pub enum ForwardAction<T> {
    Forward(T),
    Drop,
    Modify(T),
}

pub struct ProxyEngine;

impl ProxyEngine {
    pub async fn run(state: AppState, cancellation: CancellationToken) -> Result<()> {
        let _operation = logging::OperationGuard::new("proxy.run");
        let configuration = state.proxy.read().await.clone();
        tracing::info!(
            target: "witness_lib::network",
            phase = "listener_bind_started",
            bind_address = %configuration.bind_address,
            configured_port = configuration.port,
            "proxy listener bind started"
        );
        let listener = match TcpListener::bind((
            configuration.bind_address.as_str(),
            configuration.port,
        ))
        .await
        {
            Ok(listener) => listener,
            Err(error) => {
                tracing::error!(
                    target: "witness_lib::network",
                    phase = "listener_bind_failed",
                    bind_address = %configuration.bind_address,
                    configured_port = configuration.port,
                    error = %error,
                    "proxy listener bind failed"
                );
                return Err(WitnessError::Proxy(error.to_string()));
            }
        };
        let address = listener.local_addr()?;
        {
            let mut proxy = state.proxy.write().await;
            proxy.running = true;
            proxy.port = address.port();
        }
        state.event_bus.publish(Event::Proxy(ProxyEvent::Started {
            address: address.to_string(),
        }));
        tracing::info!(
            target: "witness_lib::network",
            phase = "listener_started",
            address = %address,
            "proxy listener started"
        );

        let configured_authority = state.certificate_authority.read().await.clone();
        let certificate_directory =
            std::path::PathBuf::from(&state.settings.read().await.certificate_directory);
        let status_before_load = if configured_authority.is_some() {
            CertificateStatus::Present
        } else {
            CertificateAuthority::status(&certificate_directory)
        };
        let authority = match configured_authority
            .map(Ok)
            .unwrap_or_else(|| CertificateAuthority::load_or_create(&certificate_directory))
        {
            Ok(authority) => {
                *state.certificate_authority.write().await = Some(authority.clone());
                let status = match status_before_load {
                    CertificateStatus::Missing => "generated; install the CA certificate",
                    CertificateStatus::Expired => "expired; a replacement was generated",
                    CertificateStatus::Present => "present",
                };
                state.proxy.write().await.certificate_status = status.into();
                state.event_bus.publish(Event::Proxy(ProxyEvent::TlsStatus {
                    status: status.into(),
                }));
                tracing::info!(
                    target: "witness_lib::network",
                    phase = "tls_authority_ready",
                    certificate_status = status,
                    "proxy TLS authority ready"
                );
                Some(authority)
            }
            Err(error) => {
                state.proxy.write().await.certificate_status = "unavailable".into();
                tracing::warn!(
                    target: "witness_lib::network",
                    phase = "tls_authority_unavailable",
                    error = %error,
                    "proxy TLS interception is unavailable"
                );
                state.event_bus.publish(Event::Proxy(ProxyEvent::TlsStatus {
                    status: format!("unavailable: {error}"),
                }));
                None
            }
        };

        let mut connections = JoinSet::new();
        loop {
            tokio::select! {
                _ = cancellation.cancelled() => break,
                completed = connections.join_next(), if !connections.is_empty() => {
                    if let Some(Err(error)) = completed {
                        tracing::error!(%error, "proxy connection task panicked");
                        state.event_bus.publish(Event::Proxy(ProxyEvent::Error {
                            message: "a proxy connection task ended unexpectedly".into(),
                        }));
                    }
                }
                accepted = listener.accept() => {
                    match accepted {
                        Ok((stream, peer)) => {
                            let connection_id = Uuid::new_v4().to_string();
                            update_connection_count(&state, 1).await;
                            tracing::info!(
                                target: "witness_lib::network",
                                phase = "client_connection_accepted",
                                connection_id = %connection_id,
                                peer = %peer,
                                "proxy client connection accepted"
                            );
                            let connection_state = state.clone();
                            let connection_ca = authority.clone();
                            let connection_cancel = cancellation.child_token();
                            let connection_id_for_task = connection_id.clone();
                            connections.spawn(async move {
                                if let Err(error) = handle_client(
                                    stream,
                                    connection_state.clone(),
                                    connection_ca,
                                    connection_cancel,
                                    &connection_id_for_task,
                                    peer,
                                ).await {
                                    if is_routine_tls_disconnect(&error) {
                                        tracing::debug!(
                                            target: "witness_lib::network",
                                            phase = "client_connection_closed",
                                            connection_id = %connection_id_for_task,
                                            %peer,
                                            reason = "tls_close_notify_omitted",
                                            "proxy client connection closed"
                                        );
                                    } else {
                                        tracing::warn!(
                                            target: "witness_lib::network",
                                            phase = "client_connection_failed",
                                            connection_id = %connection_id_for_task,
                                            %peer,
                                            error = %error,
                                            "proxy client connection ended with an error"
                                        );
                                    }
                                } else {
                                    tracing::debug!(
                                        target: "witness_lib::network",
                                        phase = "client_connection_closed",
                                        connection_id = %connection_id_for_task,
                                        %peer,
                                        "proxy client connection closed"
                                    );
                                }
                                update_connection_count(&connection_state, -1).await;
                            });
                        }
                        Err(error) => {
                            tracing::error!(
                                target: "witness_lib::network",
                                phase = "client_connection_accept_failed",
                                error = %error,
                                "proxy failed to accept client connection"
                            );
                            state.event_bus.publish(Event::Proxy(ProxyEvent::Error {
                                message: error.to_string(),
                            }));
                            tokio::select! {
                                _ = cancellation.cancelled() => {}
                                _ = tokio::time::sleep(std::time::Duration::from_millis(100)) => {}
                            }
                        }
                    }
                }
            }
        }

        cancellation.cancel();
        connections.abort_all();
        while let Some(completed) = connections.join_next().await {
            if let Err(error) = completed {
                tracing::error!(%error, "proxy connection task failed during shutdown");
            }
        }

        {
            let mut proxy = state.proxy.write().await;
            proxy.running = false;
            proxy.connection_count = 0;
        }
        state.event_bus.publish(Event::Proxy(ProxyEvent::Stopped));
        tracing::info!(target: "witness_lib::network", phase = "listener_stopped", "proxy listener stopped");
        Ok(())
    }
}

async fn update_connection_count(state: &AppState, change: isize) {
    let count = {
        let mut proxy = state.proxy.write().await;
        proxy.connection_count = proxy.connection_count.saturating_add_signed(change);
        proxy.connection_count
    };
    state
        .event_bus
        .publish(Event::Proxy(ProxyEvent::ConnectionCount { count }));
    tracing::debug!(
        target: "witness_lib::network",
        phase = "connection_count_changed",
        change,
        count,
        "proxy connection count changed"
    );
}

fn is_routine_tls_disconnect(error: &WitnessError) -> bool {
    matches!(
        error,
        WitnessError::Io(error)
            if error.kind() == std::io::ErrorKind::UnexpectedEof
                && error.to_string().contains("close_notify")
    )
}

struct PrefixedStream<S> {
    prefix: Bytes,
    inner: S,
}

const TLS_HANDSHAKE_RECORD: u8 = 0x16;

impl PrefixedStream<TcpStream> {
    async fn peek_first_byte(&mut self) -> std::io::Result<Option<u8>> {
        if let Some(byte) = self.prefix.first() {
            return Ok(Some(*byte));
        }
        let mut byte = [0_u8; 1];
        let read = self.inner.peek(&mut byte).await?;
        Ok((read > 0).then_some(byte[0]))
    }
}

impl<S: AsyncRead + Unpin> AsyncRead for PrefixedStream<S> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        context: &mut Context<'_>,
        buffer: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        if self.prefix.is_empty() {
            return Pin::new(&mut self.inner).poll_read(context, buffer);
        }
        let len = self.prefix.len().min(buffer.remaining());
        buffer.put_slice(&self.prefix[..len]);
        self.prefix.advance(len);
        Poll::Ready(Ok(()))
    }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for PrefixedStream<S> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        context: &mut Context<'_>,
        data: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        Pin::new(&mut self.inner).poll_write(context, data)
    }

    fn poll_flush(
        mut self: Pin<&mut Self>,
        context: &mut Context<'_>,
    ) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.inner).poll_flush(context)
    }

    fn poll_shutdown(
        mut self: Pin<&mut Self>,
        context: &mut Context<'_>,
    ) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.inner).poll_shutdown(context)
    }
}

async fn handle_client(
    mut client: TcpStream,
    state: AppState,
    authority: Option<Arc<CertificateAuthority>>,
    cancellation: CancellationToken,
    connection_id: &str,
    peer: std::net::SocketAddr,
) -> Result<()> {
    let _operation = logging::OperationGuard::new("proxy.handle_client");
    tracing::debug!(
        target: "witness_lib::network",
        phase = "client_handler_started",
        connection_id,
        %peer,
        "proxy client handler started"
    );
    let mut buffer = Vec::new();
    let mut checked_for_loop = false;
    loop {
        let request = tokio::select! {
            _ = cancellation.cancelled() => return Ok(()),
            result = read_next_request(&mut client, &mut buffer, connection_id) => result,
        };
        let request = match request {
            Ok(Some(request)) => request,
            Ok(None) => return Ok(()),
            Err(error) => {
                tracing::warn!(
                    target: "witness_lib::network",
                    phase = "request_parse_failed",
                    connection_id,
                    %peer,
                    error = %error,
                    "malformed client request received"
                );
                let _ = client.write_all(BAD_REQUEST).await;
                return Err(error);
            }
        };

        let exchange_id = Uuid::new_v4().to_string();
        let (method, target, header_count, body_bytes) = logging::request_metadata(&request);
        tracing::info!(
            target: "witness_lib::network",
            phase = "request_received",
            connection_id,
            exchange_id = %exchange_id,
            peer = %peer,
            transport = "http",
            version = ?request.version(),
            %method,
            target = %target,
            header_count,
            body_bytes,
            "proxy request received"
        );

        if !checked_for_loop {
            checked_for_loop = true;
            if client
                .local_addr()
                .is_ok_and(|local| is_own_outbound_connection(peer, local))
            {
                tracing::warn!(
                    target: "witness_lib::network",
                    phase = "request_rejected",
                    connection_id,
                    exchange_id = %exchange_id,
                    %peer,
                    reason = "proxy_loop",
                    "request from the proxy's own outbound connection rejected"
                );
                client.write_all(&loop_detected_raw()).await?;
                return Ok(());
            }
        }

        if request.method() == ::http::Method::CONNECT {
            if let Ok((host, port)) = request_destination(&request, 443) {
                let route = state.upstream_proxy().await;
                if request_would_loop(&state, &host, port, route.as_ref()).await {
                    tracing::warn!(
                        target: "witness_lib::network",
                        phase = "connect_rejected",
                        connection_id,
                        exchange_id = %exchange_id,
                        reason = "addressed_to_proxy_listener",
                        "CONNECT to the proxy listener rejected"
                    );
                    client.write_all(&loop_detected_raw()).await?;
                    return Ok(());
                }
            }
            let Some(authority) = authority else {
                tracing::error!(
                    target: "witness_lib::network",
                    phase = "connect_rejected",
                    connection_id,
                    exchange_id = %exchange_id,
                    reason = "tls_authority_unavailable",
                    "CONNECT request rejected because TLS authority is unavailable"
                );
                client.write_all(BAD_GATEWAY).await?;
                return Err(WitnessError::Tls(
                    "certificate authority is unavailable".into(),
                ));
            };
            tracing::info!(
                target: "witness_lib::network",
                phase = "connect_received",
                connection_id,
                exchange_id = %exchange_id,
                target = %logging::safe_authority(request.uri().to_string().as_str()),
                "CONNECT tunnel request received"
            );
            return handle_connect(
                client,
                request,
                std::mem::take(&mut buffer),
                state,
                authority,
                cancellation,
                connection_id,
            )
            .await;
        }

        if is_websocket_upgrade(&request) {
            return handle_websocket(
                &mut client,
                request,
                std::mem::take(&mut buffer),
                &state,
                false,
                80,
                &cancellation,
                exchange_id,
            )
            .await;
        }

        let keep_alive = is_keep_alive(request.headers());
        let request_method = request.method().clone();
        match forward_request(request, &state, false, 80, &cancellation, &exchange_id).await {
            Ok(Some(response)) => {
                let raw_response = serialize_response_for_method(&response, &request_method);
                tracing::debug!(
                    target: "witness_lib::network",
                    phase = "response_written_to_client",
                    connection_id,
                    exchange_id = %exchange_id,
                    status = response.status().as_u16(),
                    response_bytes = raw_response.len(),
                    "proxy response written to client"
                );
                client.write_all(&raw_response).await?
            }
            Ok(None) => return Ok(()),
            Err(WitnessError::Cancelled) => return Ok(()),
            Err(error) => {
                tracing::warn!(
                    target: "witness_lib::network",
                    phase = "request_failed",
                    connection_id,
                    exchange_id = %exchange_id,
                    error = %error,
                    "upstream request failed"
                );
                let payload = if error.to_string().contains("timed out") {
                    GATEWAY_TIMEOUT.to_vec()
                } else {
                    crate::tls::bad_gateway_response(&error)
                };
                client.write_all(&payload).await?;
                return Err(error);
            }
        }
        if !keep_alive {
            tracing::debug!(
                target: "witness_lib::network",
                phase = "client_keep_alive_finished",
                connection_id,
                "client requested connection close"
            );
            return Ok(());
        }
    }
}

async fn handle_connect(
    client: TcpStream,
    connect_request: Request<Vec<u8>>,
    early_bytes: Vec<u8>,
    state: AppState,
    authority: Arc<CertificateAuthority>,
    cancellation: CancellationToken,
    connection_id: &str,
) -> Result<()> {
    let _operation = logging::OperationGuard::new("proxy.handle_connect");
    let authority_text = connect_request
        .uri()
        .authority()
        .map(|value| value.as_str())
        .unwrap_or_else(|| connect_request.uri().path());
    let (host, port) = split_host_port(authority_text, 443)?;
    tracing::info!(
        target: "witness_lib::network",
        phase = "connect_target_resolved",
        connection_id,
        target_host = %host,
        "CONNECT target resolved"
    );
    let mut client = PrefixedStream {
        prefix: Bytes::from(early_bytes),
        inner: client,
    };
    client
        .write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")
        .await?;
    tracing::debug!(
        target: "witness_lib::network",
        phase = "connect_established",
        connection_id,
        target_host = %host,
        "CONNECT tunnel acknowledged"
    );

    let first_byte = tokio::select! {
        _ = cancellation.cancelled() => return Err(WitnessError::Cancelled),
        result = timeout(CLIENT_TLS_HANDSHAKE_TIMEOUT, client.peek_first_byte()) => match result {
            Ok(result) => result?,
            Err(_) => {
                tracing::debug!(
                    target: "witness_lib::network",
                    phase = "tunnel_first_byte_timed_out",
                    connection_id,
                    target_host = %host,
                    "client sent nothing through the CONNECT tunnel; closing connection"
                );
                return Ok(());
            }
        },
    };
    let Some(first_byte) = first_byte else {
        return Ok(());
    };
    if first_byte != TLS_HANDSHAKE_RECORD {
        tracing::info!(
            target: "witness_lib::network",
            phase = "plaintext_tunnel_started",
            connection_id,
            target_host = %host,
            "CONNECT tunnel carries plaintext HTTP"
        );
        let result = serve_tunnel(
            &mut client,
            &state,
            false,
            port,
            &cancellation,
            connection_id,
        )
        .await;
        let _ = client.shutdown().await;
        return result;
    }

    let acceptor = TlsAcceptor::from(authority.server_config_for_host(&host)?);
    let client_tls = tokio::select! {
        _ = cancellation.cancelled() => return Err(WitnessError::Cancelled),
        result = timeout(CLIENT_TLS_HANDSHAKE_TIMEOUT, acceptor.accept(client)) => match result {
            Ok(result) => result.map_err(|error| WitnessError::Tls(error.to_string())),
            Err(_) => {
                tracing::debug!(
                    target: "witness_lib::network",
                    phase = "client_tls_handshake_timed_out",
                    connection_id,
                    target_host = %host,
                    "client TLS handshake timed out; closing connection"
                );
                return Ok(());
            }
        },
    };
    let mut client_tls = match client_tls {
        Ok(stream) => stream,
        Err(error) => {
            tracing::warn!(
                target: "witness_lib::network",
                phase = "client_tls_handshake_failed",
                connection_id,
                target_host = %host,
                error = %error,
                "client TLS handshake failed"
            );
            return Err(error);
        }
    };
    let alpn = client_tls
        .get_ref()
        .1
        .alpn_protocol()
        .map(|protocol| String::from_utf8_lossy(protocol).into_owned())
        .unwrap_or_else(|| "none".into());
    tracing::info!(
        target: "witness_lib::network",
        phase = "client_tls_handshake_completed",
        connection_id,
        target_host = %host,
        alpn = %alpn,
        "client TLS handshake completed"
    );
    if alpn == "h2" {
        return handle_http2_client(client_tls, state, port, cancellation, connection_id).await;
    }

    let result = serve_tunnel(
        &mut client_tls,
        &state,
        true,
        port,
        &cancellation,
        connection_id,
    )
    .await;
    let _ = client_tls.shutdown().await;
    result
}

async fn serve_tunnel<S>(
    client: &mut S,
    state: &AppState,
    tls: bool,
    port: u16,
    cancellation: &CancellationToken,
    connection_id: &str,
) -> Result<()>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let transport = if tls { "https" } else { "http" };
    let mut buffer = Vec::new();
    loop {
        let request = tokio::select! {
            _ = cancellation.cancelled() => return Ok(()),
            result = read_next_request(client, &mut buffer, connection_id) => result?,
        };
        let Some(request) = request else {
            return Ok(());
        };
        let exchange_id = Uuid::new_v4().to_string();
        let (method, target, header_count, body_bytes) = logging::request_metadata(&request);
        tracing::info!(
            target: "witness_lib::network",
            phase = "request_received",
            connection_id,
            exchange_id = %exchange_id,
            transport,
            version = ?request.version(),
            %method,
            target = %target,
            header_count,
            body_bytes,
            "request received inside CONNECT tunnel"
        );
        if is_websocket_upgrade(&request) {
            return handle_websocket(
                client,
                request,
                std::mem::take(&mut buffer),
                state,
                tls,
                port,
                cancellation,
                exchange_id,
            )
            .await;
        }
        let keep_alive = is_keep_alive(request.headers());
        let request_method = request.method().clone();
        match forward_request(request, state, tls, port, cancellation, &exchange_id).await {
            Ok(Some(response)) => {
                let raw_response = serialize_response_for_method(&response, &request_method);
                tracing::debug!(
                    target: "witness_lib::network",
                    phase = "response_written_to_client",
                    connection_id,
                    exchange_id = %exchange_id,
                    transport,
                    status = response.status().as_u16(),
                    response_bytes = raw_response.len(),
                    "response written to client inside CONNECT tunnel"
                );
                client.write_all(&raw_response).await?
            }
            Ok(None) | Err(WitnessError::Cancelled) => return Ok(()),
            Err(error) => {
                tracing::warn!(
                    target: "witness_lib::network",
                    phase = "request_failed",
                    connection_id,
                    exchange_id = %exchange_id,
                    transport,
                    error = %error,
                    "upstream request inside CONNECT tunnel failed"
                );
                let payload = if error.to_string().contains("timed out") {
                    GATEWAY_TIMEOUT.to_vec()
                } else {
                    crate::tls::bad_gateway_response(&error)
                };
                client.write_all(&payload).await?;
                let _ = client.shutdown().await;
                return Err(error);
            }
        }
        if !keep_alive {
            return Ok(());
        }
    }
}

async fn handle_http2_client<T>(
    client: T,
    state: AppState,
    default_port: u16,
    cancellation: CancellationToken,
    connection_id: &str,
) -> Result<()>
where
    T: AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    let _operation = logging::OperationGuard::new("proxy.handle_http2_client");
    tracing::info!(
        target: "witness_lib::network",
        phase = "http2_connection_started",
        connection_id,
        "HTTP/2 client connection started"
    );
    let mut connection = match h2::server::handshake(client).await.map_err(http2_error) {
        Ok(connection) => connection,
        Err(error) => {
            tracing::warn!(
                target: "witness_lib::network",
                phase = "http2_connection_handshake_failed",
                connection_id,
                error = %error,
                "HTTP/2 client connection handshake failed"
            );
            return Err(error);
        }
    };
    let mut streams = JoinSet::new();

    loop {
        tokio::select! {
            _ = cancellation.cancelled() => break,
            completed = streams.join_next(), if !streams.is_empty() => {
                if let Some(Err(error)) = completed {
                    tracing::warn!(%error, "HTTP/2 stream task panicked");
                }
            }
            incoming = connection.accept() => {
                let Some(incoming) = incoming else {
                    break;
                };
                let (request, mut responder) = incoming.map_err(http2_error)?;
                let stream_state = state.clone();
                let stream_cancellation = cancellation.child_token();
                let exchange_id = Uuid::new_v4().to_string();
                let connection_id_for_stream = connection_id.to_string();
                tracing::debug!(
                    target: "witness_lib::network",
                    phase = "http2_stream_received",
                    connection_id,
                    exchange_id = %exchange_id,
                    "HTTP/2 request stream received"
                );
                streams.spawn(async move {
                    let request = match collect_http2_request(request).await {
                        Ok(request) => request,
                        Err(error) => {
                            tracing::warn!(
                                target: "witness_lib::network",
                                phase = "http2_request_body_failed",
                                connection_id = %connection_id_for_stream,
                                exchange_id = %exchange_id,
                                error = %error,
                                "HTTP/2 request body could not be collected"
                            );
                            responder.send_reset(h2::Reason::PROTOCOL_ERROR);
                            return;
                        }
                    };
                    let (method, target, header_count, body_bytes) = logging::request_metadata(&request);
                    tracing::info!(
                        target: "witness_lib::network",
                        phase = "request_received",
                        connection_id = %connection_id_for_stream,
                        exchange_id = %exchange_id,
                        transport = "https",
                        version = ?request.version(),
                        %method,
                        target = %target,
                        header_count,
                        body_bytes,
                        protocol = "h2",
                        "HTTP/2 request received"
                    );
                    match forward_request(request, &stream_state, true, default_port, &stream_cancellation, &exchange_id).await {
                        Ok(Some(response)) => {
                            let status = response.status().as_u16();
                            let response_bytes = serialize_response(&response).len();
                            match send_http2_response(responder, response).await {
                                Ok(()) => {
                                    tracing::debug!(
                                        target: "witness_lib::network",
                                        phase = "response_written_to_client",
                                        connection_id = %connection_id_for_stream,
                                        exchange_id = %exchange_id,
                                        status,
                                        response_bytes,
                                        protocol = "h2",
                                        "HTTP/2 response written to client"
                                    );
                                }
                                Err(error) if error.client_cancelled() => {
                                    tracing::debug!(
                                        target: "witness_lib::network",
                                        phase = "response_delivery_cancelled",
                                        connection_id = %connection_id_for_stream,
                                        exchange_id = %exchange_id,
                                        status,
                                        response_bytes,
                                        error = %error,
                                        "HTTP/2 client cancelled response delivery"
                                    );
                                }
                                Err(error) => {
                                    tracing::warn!(
                                        target: "witness_lib::network",
                                        phase = "response_delivery_error",
                                        connection_id = %connection_id_for_stream,
                                        exchange_id = %exchange_id,
                                        status,
                                        response_bytes,
                                        error = %error,
                                        "HTTP/2 response delivery failed"
                                    );
                                }
                            }
                        }
                        Ok(None) | Err(WitnessError::Cancelled) => {
                            tracing::debug!(
                                target: "witness_lib::network",
                                phase = "http2_stream_cancelled",
                                connection_id = %connection_id_for_stream,
                                exchange_id = %exchange_id,
                                "HTTP/2 request stream cancelled or dropped"
                            );
                            responder.send_reset(h2::Reason::CANCEL);
                        }
                        Err(error) => {
                            tracing::warn!(
                                target: "witness_lib::network",
                                phase = "request_failed",
                                connection_id = %connection_id_for_stream,
                                exchange_id = %exchange_id,
                                error = %error,
                                protocol = "h2",
                                "HTTP/2 upstream request failed"
                            );
                            let status = if error.to_string().contains("timed out") {
                                StatusCode::GATEWAY_TIMEOUT
                            } else {
                                StatusCode::BAD_GATEWAY
                            };
                            let body = if status == StatusCode::GATEWAY_TIMEOUT {
                                b"Gateway Timeout".to_vec()
                            } else {
                                crate::tls::bad_gateway_body(&error)
                            };
                            let response = Response::builder()
                                .status(status)
                                .body(body)
                                .expect("static HTTP/2 error response");
                            let _ = send_http2_response(responder, response).await;
                        }
                    }
                });
            }
        }
    }

    cancellation.cancel();
    streams.abort_all();
    while let Some(completed) = streams.join_next().await {
        if let Err(error) = completed {
            tracing::warn!(
                target: "witness_lib::network",
                phase = "http2_stream_shutdown_failed",
                connection_id,
                error = %error,
                "HTTP/2 stream task failed during shutdown"
            );
        }
    }
    tracing::info!(
        target: "witness_lib::network",
        phase = "http2_connection_stopped",
        connection_id,
        "HTTP/2 client connection stopped"
    );
    Ok(())
}

async fn collect_http2_request(request: Request<h2::RecvStream>) -> Result<Request<Vec<u8>>> {
    let (mut parts, body) = request.into_parts();
    parts.version = ::http::Version::HTTP_2;
    let bytes = collect_http2_body(body).await?;
    Ok(Request::from_parts(parts, bytes))
}

async fn collect_http2_body(mut body: h2::RecvStream) -> Result<Vec<u8>> {
    let mut output = Vec::new();
    while let Some(chunk) = body.data().await {
        let chunk = chunk.map_err(http2_error)?;
        if output.len().saturating_add(chunk.len()) > MAX_MESSAGE_SIZE {
            return Err(WitnessError::InvalidHttp(
                "HTTP/2 message body exceeds 100 MiB".into(),
            ));
        }
        output.extend_from_slice(&chunk);
        body.flow_control()
            .release_capacity(chunk.len())
            .map_err(http2_error)?;
    }
    Ok(output)
}

async fn send_http2_response(
    mut responder: h2::server::SendResponse<Bytes>,
    response: Response<Vec<u8>>,
) -> Result<()> {
    let (mut parts, body) = response.into_parts();
    parts.version = ::http::Version::HTTP_2;
    remove_connection_headers(&mut parts.headers);
    let response = Response::from_parts(parts, ());
    let end_stream = body.is_empty();
    let mut stream = responder
        .send_response(response, end_stream)
        .map_err(http2_error)?;
    if !end_stream {
        send_http2_body(&mut stream, Bytes::from(body)).await?;
    }
    Ok(())
}

#[derive(Clone, Copy)]
enum InterceptionKind {
    Request,
    Response,
}

struct InterceptionContext {
    url: String,
    domain: String,
    ip_address: String,
    protocol: String,
    method: String,
    content_type: String,
    request: String,
    cookie_names: String,
    cookie_values: String,
    headers: String,
    body: String,
    param_names: String,
    param_values: String,
    listener_port: String,
    in_scope: bool,
}

async fn should_intercept(
    state: &AppState,
    kind: InterceptionKind,
    url: &str,
    build_context: impl FnOnce() -> InterceptionContext,
) -> bool {
    let direction = match kind {
        InterceptionKind::Request => "request",
        InterceptionKind::Response => "response",
    };
    let proxy = state.proxy.read().await;
    let proxy_intercepting = proxy.intercepting;
    let listener_port = proxy.port;
    drop(proxy);
    let intercept_mode = state.settings.read().await.proxy_intercept_mode.clone();
    let matches_mode = matches!(
        (kind, intercept_mode.as_str()),
        (InterceptionKind::Request, "allRequests")
            | (InterceptionKind::Response, "allResponses")
            | (InterceptionKind::Request, "requestsAndResponses")
            | (InterceptionKind::Response, "requestsAndResponses")
    );
    if !proxy_intercepting || !matches_mode {
        tracing::debug!(
            target: "witness_lib::network::interception",
            phase = "decision",
            direction,
            url = %logging::safe_url(url),
            enabled = proxy_intercepting,
            mode_matches = matches_mode,
            decision = false,
            reason = "disabled_or_mode_mismatch",
            "interception decision evaluated"
        );
        return false;
    }
    let mut context = build_context();
    context.listener_port = listener_port.to_string();
    let settings = state.settings.read().await.clone();
    let in_scope = state.scope.is_in_scope(&context.domain).await;
    if settings.intercept_in_scope_only && !in_scope {
        tracing::debug!(
            target: "witness_lib::network::interception",
            phase = "decision",
            direction,
            url = %logging::safe_url(context.url.as_str()),
            in_scope,
            decision = false,
            reason = "out_of_scope",
            "interception decision evaluated"
        );
        return false;
    }
    context.in_scope = in_scope;
    if !matches_content_type_filters(&settings.intercept_content_types, &context) {
        tracing::debug!(
            target: "witness_lib::network::interception",
            phase = "decision",
            direction,
            url = %logging::safe_url(context.url.as_str()),
            content_type = %context.content_type,
            decision = false,
            reason = "content_type_filter",
            "interception decision evaluated"
        );
        return false;
    }
    let rules = match kind {
        InterceptionKind::Request => &settings.request_interception_rules,
        InterceptionKind::Response => &settings.response_interception_rules,
    };
    let decision = rules_match(rules, &context);
    tracing::debug!(
        target: "witness_lib::network::interception",
        phase = "decision",
        direction,
        url = %logging::safe_url(context.url.as_str()),
        in_scope,
        content_type = %context.content_type,
        enabled_rules = rules.iter().filter(|rule| rule.enabled).count(),
        decision,
        reason = if decision { "rules_match" } else { "rules_no_match" },
        "interception decision evaluated"
    );
    decision
}

fn matches_content_type_filters(filters: &[String], context: &InterceptionContext) -> bool {
    filters.is_empty()
        || filters
            .iter()
            .any(|filter| matches_content_type_filter(filter, context))
}

fn matches_content_type_filter(filter: &str, context: &InterceptionContext) -> bool {
    let content_type = context.content_type.to_ascii_lowercase();
    let extension = file_extension(&context.url);
    match filter {
        "html" => matches!(extension, "html" | "htm" | "xhtml") || content_type.contains("html"),
        "javascript" => {
            matches!(extension, "js" | "mjs" | "cjs" | "jsx" | "ts" | "tsx")
                || content_type.contains("javascript")
                || content_type.contains("ecmascript")
        }
        "css" => extension == "css" || content_type.contains("text/css"),
        "json" => extension == "json" || content_type.contains("json"),
        "xml" => matches!(extension, "xml" | "svg") || content_type.contains("xml"),
        "images" => {
            matches!(
                extension,
                "avif" | "bmp" | "gif" | "ico" | "jpeg" | "jpg" | "png" | "webp"
            ) || content_type.starts_with("image/")
        }
        "fonts" => {
            matches!(extension, "eot" | "otf" | "ttf" | "woff" | "woff2")
                || content_type.starts_with("font/")
                || content_type.contains("font")
        }
        "media" => {
            matches!(
                extension,
                "aac" | "m4a" | "mkv" | "mov" | "mp3" | "mp4" | "ogg" | "wav" | "webm"
            ) || content_type.starts_with("audio/")
                || content_type.starts_with("video/")
        }
        "documents" => {
            matches!(
                extension,
                "csv" | "doc" | "docx" | "pdf" | "ppt" | "pptx" | "txt" | "xls" | "xlsx"
            ) || content_type.contains("pdf")
                || content_type.contains("msword")
                || content_type.contains("spreadsheet")
                || content_type.contains("presentation")
                || content_type.starts_with("text/plain")
        }
        "other" => ![
            "html",
            "javascript",
            "css",
            "json",
            "xml",
            "images",
            "fonts",
            "media",
            "documents",
        ]
        .iter()
        .any(|known| matches_content_type_filter(known, context)),
        _ => false,
    }
}

fn file_extension(url: &str) -> &str {
    let resource = url
        .split(['?', '#'])
        .next()
        .unwrap_or(url)
        .rsplit('/')
        .next()
        .unwrap_or_default();
    resource
        .rsplit_once('.')
        .map(|(_, extension)| extension)
        .unwrap_or_default()
}

fn rules_match(rules: &[InterceptionRule], context: &InterceptionContext) -> bool {
    let mut result = None;
    for rule in rules.iter().filter(|rule| rule.enabled) {
        let matches = rule_matches(rule, context);
        result = Some(match result {
            None => matches,
            Some(current) if rule.operator == "or" => current || matches,
            Some(current) => current && matches,
        });
    }
    result.unwrap_or(true)
}

fn rule_matches(rule: &InterceptionRule, context: &InterceptionContext) -> bool {
    if rule.match_type == "inScope" {
        return match rule.relationship.as_str() {
            "isInScope" => context.in_scope,
            "isNotInScope" => !context.in_scope,
            _ => false,
        };
    }
    let value = match rule.match_type.as_str() {
        "url" => &context.url,
        "domain" => &context.domain,
        "ipAddress" => &context.ip_address,
        "protocol" => &context.protocol,
        "fileExtension" => file_extension(&context.url),
        "httpMethod" => &context.method,
        "contentType" => &context.content_type,
        "request" => &context.request,
        "cookieName" => &context.cookie_names,
        "cookieValue" => &context.cookie_values,
        "anyHeader" => &context.headers,
        "body" => &context.body,
        "paramName" => &context.param_names,
        "paramValue" => &context.param_values,
        "listenerPort" => &context.listener_port,
        _ => return false,
    };
    let regex_matches = if rule.condition.len() > MAX_REGEX_LEN {
        tracing::warn!(
            target: "witness_lib::network::interception",
            condition_len = rule.condition.len(),
            max_len = MAX_REGEX_LEN,
            "interception regex too long; treating as no-match"
        );
        false
    } else {
        cached_interception_regex(&rule.condition).is_some_and(|regex| regex.is_match(value))
    };
    let contains = rule
        .condition
        .split(',')
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .any(|part| {
            value
                .to_ascii_lowercase()
                .contains(&part.to_ascii_lowercase())
        });
    match rule.relationship.as_str() {
        "matches" => regex_matches,
        "doesNotMatch" => !regex_matches,
        "contains" => contains,
        "doesNotContain" => !contains,
        _ => false,
    }
}

#[allow(clippy::too_many_arguments)]
fn build_interception_context(
    url: &str,
    domain: &str,
    ip_address: &str,
    protocol: &str,
    method: &str,
    content_type: &str,
    headers: &::http::HeaderMap,
    body: &[u8],
    request_raw: &[u8],
    response: bool,
) -> InterceptionContext {
    let request = String::from_utf8_lossy(request_raw).into_owned();
    let (param_names, param_values) = parameter_fields(url, &request);
    let (cookie_names, cookie_values) = cookie_fields(headers, response);
    InterceptionContext {
        url: url.into(),
        domain: domain.into(),
        ip_address: ip_address.into(),
        protocol: protocol.into(),
        method: method.into(),
        content_type: content_type.into(),
        request,
        cookie_names,
        cookie_values,
        headers: headers_text(headers),
        body: String::from_utf8_lossy(body).into_owned(),
        param_names,
        param_values,
        listener_port: String::new(),
        in_scope: false,
    }
}

fn headers_text(headers: &::http::HeaderMap) -> String {
    headers
        .iter()
        .map(|(name, value)| format!("{}: {}", name.as_str(), value.to_str().unwrap_or_default()))
        .collect::<Vec<_>>()
        .join("\n")
}

fn cookie_fields(headers: &::http::HeaderMap, response: bool) -> (String, String) {
    let header_name = if response {
        header::SET_COOKIE
    } else {
        header::COOKIE
    };
    let mut names = Vec::new();
    let mut values = Vec::new();
    for value in headers.get_all(header_name).iter() {
        let raw = value.to_str().unwrap_or_default();
        let pairs = if response {
            raw.split(';').take(1).collect::<Vec<_>>()
        } else {
            raw.split(';').collect::<Vec<_>>()
        };
        for pair in pairs {
            if let Some((name, value)) = pair.trim().split_once('=') {
                names.push(name.trim());
                values.push(value.trim());
            }
        }
    }
    (names.join(","), values.join(","))
}

fn parameter_fields(url: &str, request: &str) -> (String, String) {
    let mut pairs = Vec::new();
    if let Some((_, query)) = url.split_once('?') {
        collect_form_pairs(query, &mut pairs);
    }
    let (head, body) = request
        .split_once("\r\n\r\n")
        .or_else(|| request.split_once("\n\n"))
        .unwrap_or((request, ""));
    let form_encoded = head.lines().any(|line| {
        line.to_ascii_lowercase()
            .starts_with("content-type: application/x-www-form-urlencoded")
    });
    if form_encoded {
        collect_form_pairs(body, &mut pairs);
    }
    let names = pairs
        .iter()
        .map(|(name, _)| name.as_str())
        .collect::<Vec<_>>()
        .join(",");
    let values = pairs
        .iter()
        .map(|(_, value)| value.as_str())
        .collect::<Vec<_>>()
        .join(",");
    (names, values)
}

fn collect_form_pairs(value: &str, pairs: &mut Vec<(String, String)>) {
    for part in value.split('&').filter(|part| !part.is_empty()) {
        let (name, value) = part.split_once('=').unwrap_or((part, ""));
        let decode = |part: &str| {
            percent_decode_str(&part.replace('+', " "))
                .decode_utf8_lossy()
                .into_owned()
        };
        pairs.push((decode(name), decode(value)));
    }
}

fn literal_ip_address(host: &str) -> String {
    host.trim_matches(['[', ']'])
        .parse::<std::net::IpAddr>()
        .map(|address| address.to_string())
        .unwrap_or_default()
}

fn header_has_token(headers: &::http::HeaderMap, name: header::HeaderName, token: &str) -> bool {
    headers
        .get_all(name)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(','))
        .any(|value| value.trim().eq_ignore_ascii_case(token))
}

fn is_websocket_upgrade(request: &Request<Vec<u8>>) -> bool {
    request.version() == ::http::Version::HTTP_11
        && request.method() == ::http::Method::GET
        && header_has_token(request.headers(), header::CONNECTION, "upgrade")
        && header_has_token(request.headers(), header::UPGRADE, "websocket")
}

fn is_websocket_switch(response: &Response<Vec<u8>>) -> bool {
    response.status() == StatusCode::SWITCHING_PROTOCOLS
        && header_has_token(response.headers(), header::CONNECTION, "upgrade")
        && header_has_token(response.headers(), header::UPGRADE, "websocket")
}

#[allow(clippy::too_many_arguments)]
async fn handle_websocket<C>(
    client: &mut C,
    request: Request<Vec<u8>>,
    client_remainder: Vec<u8>,
    state: &AppState,
    tls: bool,
    default_port: u16,
    cancellation: &CancellationToken,
    exchange_id: String,
) -> Result<()>
where
    C: AsyncRead + AsyncWrite + Unpin,
{
    let _operation = logging::OperationGuard::new("proxy.handle_websocket");
    let project_generation = state.project_generation.load(Ordering::Acquire);
    let started = Instant::now();
    tracing::info!(
        target: "witness_lib::network",
        phase = "websocket_handshake_started",
        exchange_id = %exchange_id,
        transport = if tls { "wss" } else { "ws" },
        "WebSocket handshake processing started"
    );
    state.traffic_stats.record_processed();
    let scheme = if tls { "wss" } else { "ws" };
    let (original_host, _) = request_destination(&request, default_port)?;
    let original_path = request
        .uri()
        .path_and_query()
        .map(|value| value.as_str())
        .unwrap_or("/");
    let original_url = format!("{scheme}://{original_host}{original_path}");
    let request = if should_intercept(state, InterceptionKind::Request, &original_url, || {
        build_interception_context(
            &original_url,
            &original_host,
            &literal_ip_address(&original_host),
            scheme,
            request.method().as_str(),
            "",
            request.headers(),
            request.body(),
            &serialize_request(&request),
            false,
        )
    })
    .await
    {
        let request_raw_for_rules = serialize_request(&request);
        match state
            .interceptions
            .intercept_request(request_raw_for_rules, original_url, &state.event_bus)
            .await?
        {
            InterceptionResolution::Forward => {
                tracing::debug!(
                    target: "witness_lib::network",
                    phase = "request_interception_resolved",
                    exchange_id = %exchange_id,
                    action = "forward",
                    "WebSocket request interception forwarded"
                );
                request
            }
            InterceptionResolution::Drop => {
                tracing::info!(
                    target: "witness_lib::network",
                    phase = "request_dropped",
                    exchange_id = %exchange_id,
                    "WebSocket request dropped by interception"
                );
                return Ok(());
            }
            InterceptionResolution::Modify(raw) => {
                tracing::debug!(
                    target: "witness_lib::network",
                    phase = "request_modified",
                    exchange_id = %exchange_id,
                    modified_bytes = raw.len(),
                    "WebSocket request modified by interception"
                );
                parse_request(&raw)?
                    .ok_or_else(|| {
                        WitnessError::InvalidHttp(
                            "modified WebSocket handshake request is incomplete".into(),
                        )
                    })?
                    .0
            }
        }
    } else {
        request
    };
    if !is_websocket_upgrade(&request) {
        return Err(WitnessError::InvalidHttp(
            "modified WebSocket handshake no longer requests an upgrade".into(),
        ));
    }

    let (host, port) = request_destination(&request, default_port)?;
    let path = request
        .uri()
        .path_and_query()
        .map(|value| value.as_str())
        .unwrap_or("/");
    let url = format!("{scheme}://{host}{path}");
    let mut request = request;
    request.headers_mut().remove("proxy-connection");
    let raw_request = serialize_request(&request);
    state.traffic_stats.record_sent(raw_request.len());
    let timeout_duration = state.upstream_timeout().await;
    let upstream_proxy = state.upstream_proxy().await;
    tracing::info!(
        target: "witness_lib::network",
        phase = "request_sent_upstream",
        exchange_id = %exchange_id,
        host = %host,
        port,
        method = %request.method(),
        target = %logging::safe_url(url.as_str()),
        request_bytes = raw_request.len(),
        route = if upstream_proxy.is_some() { "upstream_proxy" } else { "direct" },
        "WebSocket handshake sent upstream"
    );
    if request_would_loop(state, &host, port, upstream_proxy.as_ref()).await {
        tracing::warn!(
            target: "witness_lib::network",
            phase = "request_rejected",
            exchange_id = %exchange_id,
            host = %host,
            port,
            reason = "addressed_to_proxy_listener",
            "WebSocket handshake addressed to the proxy listener rejected"
        );
        let response = loop_detected_raw();
        state
            .event_bus
            .publish_forward(ForwardEvent {
                id: exchange_id,
                project_generation,
                method: request.method().to_string(),
                url,
                host,
                ip: None,
                request: raw_request,
                response: response.clone(),
                status: StatusCode::LOOP_DETECTED.as_u16(),
                duration_ms: started.elapsed().as_millis() as u64,
            })
            .await;
        client.write_all(&response).await?;
        return Ok(());
    }
    let mut upstream = tokio::select! {
        _ = cancellation.cancelled() => return Err(WitnessError::Cancelled),
        result = timeout(
            timeout_duration,
            upstream::connect_with_context(
                upstream_proxy.as_ref(),
                &host,
                port,
                Some(&exchange_id),
            ),
        ) => result
            .map_err(|_| WitnessError::Proxy("WebSocket upstream connection timed out".into()))??,
    };
    let _registration = OutboundRegistration::register(&upstream);
    let upstream_ip = upstream
        .peer_addr()
        .ok()
        .map(|address| address.ip().to_string());

    if tls {
        let server_name = rustls::pki_types::ServerName::try_from(host.clone())
            .map_err(|error| WitnessError::Tls(error.to_string()))?;
        let mut tls_config = {
            let config = state.upstream_tls_config.read().await;
            config.as_ref().clone()
        };
        tls_config.alpn_protocols = vec![b"http/1.1".to_vec()];
        let connector = TlsConnector::from(Arc::new(tls_config));
        let mut upstream = tokio::select! {
            _ = cancellation.cancelled() => return Err(WitnessError::Cancelled),
            result = timeout(timeout_duration, connector.connect(server_name, upstream)) => result
                .map_err(|_| WitnessError::Proxy("WebSocket TLS handshake timed out".into()))?
                .map_err(|error| crate::tls::handshake_error(&host, port, &error))?,
        };
        proxy_websocket_stream(
            client,
            &mut upstream,
            request,
            raw_request,
            client_remainder,
            url,
            host,
            upstream_ip,
            state,
            cancellation,
            started,
            &exchange_id,
            project_generation,
        )
        .await
    } else {
        proxy_websocket_stream(
            client,
            &mut upstream,
            request,
            raw_request,
            client_remainder,
            url,
            host,
            upstream_ip,
            state,
            cancellation,
            started,
            &exchange_id,
            project_generation,
        )
        .await
    }
}

#[allow(clippy::too_many_arguments)]
async fn proxy_websocket_stream<C, U>(
    client: &mut C,
    upstream: &mut U,
    request: Request<Vec<u8>>,
    raw_request: Vec<u8>,
    client_remainder: Vec<u8>,
    url: String,
    host: String,
    upstream_ip: Option<String>,
    state: &AppState,
    cancellation: &CancellationToken,
    started: Instant,
    exchange_id: &str,
    project_generation: u64,
) -> Result<()>
where
    C: AsyncRead + AsyncWrite + Unpin,
    U: AsyncRead + AsyncWrite + Unpin,
{
    let _operation = logging::OperationGuard::new("proxy.proxy_websocket_stream");
    let timeout_duration = state.upstream_timeout().await;
    let (raw_upstream_response, upstream_remainder) = tokio::select! {
        _ = cancellation.cancelled() => return Err(WitnessError::Cancelled),
        result = timeout(timeout_duration, async {
            upstream.write_all(&raw_request).await?;
            read_upstream_response_with_remainder(upstream, request.method()).await
        }) => result
            .map_err(|_| WitnessError::Proxy("WebSocket upgrade timed out".into()))??,
    };
    state
        .traffic_stats
        .record_received(raw_upstream_response.len());
    let mut response = parse_response_for_method(&raw_upstream_response, request.method())?
        .ok_or_else(|| WitnessError::InvalidHttp("incomplete WebSocket handshake response".into()))?
        .0;
    let upstream_switched = is_websocket_switch(&response);
    let (status, response_headers, response_body) = logging::response_metadata(&response);
    tracing::info!(
        target: "witness_lib::network",
        phase = "response_received_upstream",
        exchange_id,
        status,
        header_count = response_headers,
        body_bytes = response_body,
        response_bytes = raw_upstream_response.len(),
        protocol = "http/1.1",
        "WebSocket handshake response received upstream"
    );
    let response_content_type = response
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default();
    if should_intercept(state, InterceptionKind::Response, &url, || {
        build_interception_context(
            &url,
            &host,
            upstream_ip.as_deref().unwrap_or_default(),
            if url.starts_with("wss:") { "wss" } else { "ws" },
            request.method().as_str(),
            response_content_type,
            response.headers(),
            response.body(),
            &raw_request,
            true,
        )
    })
    .await
    {
        let raw = serialize_response(&response);
        response = match state
            .interceptions
            .intercept_response(raw, raw_request.clone(), url.clone(), &state.event_bus)
            .await?
        {
            InterceptionResolution::Forward => {
                tracing::debug!(
                    target: "witness_lib::network",
                    phase = "response_interception_resolved",
                    exchange_id,
                    action = "forward",
                    "WebSocket response interception forwarded"
                );
                response
            }
            InterceptionResolution::Drop => {
                tracing::info!(
                    target: "witness_lib::network",
                    phase = "response_dropped",
                    exchange_id,
                    "WebSocket response dropped by interception"
                );
                return Ok(());
            }
            InterceptionResolution::Modify(raw) => {
                tracing::debug!(
                    target: "witness_lib::network",
                    phase = "response_modified",
                    exchange_id,
                    modified_bytes = raw.len(),
                    "WebSocket response modified by interception"
                );
                parse_response_for_method(&raw, request.method())?
                    .ok_or_else(|| {
                        WitnessError::InvalidHttp(
                            "modified WebSocket handshake response is incomplete".into(),
                        )
                    })?
                    .0
            }
        };
    }

    let status = response.status().as_u16();
    let raw_response = serialize_response(&response);
    tracing::info!(
        target: "witness_lib::network",
        phase = "response_returned_to_client",
        exchange_id,
        status,
        response_bytes = raw_response.len(),
        duration_ms = started.elapsed().as_millis() as u64,
        "WebSocket handshake response returned to client"
    );
    state
        .event_bus
        .publish_forward(ForwardEvent {
            id: exchange_id.to_string(),
            project_generation,
            method: request.method().to_string(),
            url,
            host,
            ip: upstream_ip,
            request: raw_request,
            response: raw_response.clone(),
            status,
            duration_ms: started.elapsed().as_millis() as u64,
        })
        .await;
    client.write_all(&raw_response).await?;

    if !upstream_switched || !is_websocket_switch(&response) {
        return Ok(());
    }
    if !upstream_remainder.is_empty() {
        client.write_all(&upstream_remainder).await?;
    }
    if !client_remainder.is_empty() {
        upstream.write_all(&client_remainder).await?;
    }
    tokio::select! {
        _ = cancellation.cancelled() => {
            tracing::debug!(
                target: "witness_lib::network",
                phase = "websocket_tunnel_cancelled",
                exchange_id,
                "WebSocket tunnel cancelled"
            );
            Ok(())
        },
        result = copy_bidirectional(client, upstream) => {
            let (client_to_upstream, upstream_to_client) = result?;
            tracing::info!(
                target: "witness_lib::network",
                phase = "websocket_tunnel_closed",
                exchange_id,
                client_to_upstream,
                upstream_to_client,
                duration_ms = started.elapsed().as_millis() as u64,
                "WebSocket tunnel closed"
            );
            Ok(())
        }
    }
}

async fn forward_request(
    request: Request<Vec<u8>>,
    state: &AppState,
    tls: bool,
    default_port: u16,
    cancellation: &CancellationToken,
    exchange_id: &str,
) -> Result<Option<Response<Vec<u8>>>> {
    let started = Instant::now();
    let result =
        forward_request_inner(request, state, tls, default_port, cancellation, exchange_id).await;
    match &result {
        Ok(Some(response)) => tracing::debug!(
            target: "witness_lib::network",
            phase = "forwarding_completed",
            exchange_id,
            status = response.status().as_u16(),
            duration_ms = started.elapsed().as_millis() as u64,
            "request forwarding completed"
        ),
        Ok(None) => tracing::info!(
            target: "witness_lib::network",
            phase = "forwarding_completed_without_response",
            exchange_id,
            duration_ms = started.elapsed().as_millis() as u64,
            "request forwarding completed without a response"
        ),
        Err(error) => tracing::error!(
            target: "witness_lib::network",
            phase = "forwarding_failed",
            exchange_id,
            duration_ms = started.elapsed().as_millis() as u64,
            error = %error,
            "request forwarding failed"
        ),
    }
    result
}

async fn forward_request_inner(
    request: Request<Vec<u8>>,
    state: &AppState,
    tls: bool,
    default_port: u16,
    cancellation: &CancellationToken,
    exchange_id: &str,
) -> Result<Option<Response<Vec<u8>>>> {
    let _operation = logging::OperationGuard::new("proxy.forward_request");
    let project_generation = state.project_generation.load(Ordering::Acquire);
    let started = Instant::now();
    let (received_method, received_target, received_headers, received_body) =
        logging::request_metadata(&request);
    tracing::info!(
        target: "witness_lib::network",
        phase = "forwarding_started",
        exchange_id,
        transport = if tls { "https" } else { "http" },
        method = %received_method,
        target = %received_target,
        header_count = received_headers,
        body_bytes = received_body,
        headers = %logging::header_names(request.headers()),
        "request forwarding started"
    );
    state.traffic_stats.record_processed();
    let (original_host, _) = request_destination(&request, default_port)?;
    let scheme = if tls { "https" } else { "http" };
    let original_path = request
        .uri()
        .path_and_query()
        .map(|value| value.as_str())
        .unwrap_or("/");
    let original_url = format!("{scheme}://{original_host}{original_path}");
    let request_content_type = request
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default();
    let should_intercept_request =
        should_intercept(state, InterceptionKind::Request, &original_url, || {
            build_interception_context(
                &original_url,
                &original_host,
                &literal_ip_address(&original_host),
                scheme,
                request.method().as_str(),
                request_content_type,
                request.headers(),
                request.body(),
                &serialize_request(&request),
                false,
            )
        })
        .await;
    tracing::debug!(
        target: "witness_lib::network",
        phase = "request_interception_evaluated",
        exchange_id,
        enabled = should_intercept_request,
        "request interception decision evaluated"
    );
    let mut request = if should_intercept_request {
        let request_raw_for_rules = serialize_request(&request);
        match state
            .interceptions
            .intercept_request(request_raw_for_rules, original_url, &state.event_bus)
            .await?
        {
            InterceptionResolution::Forward => {
                tracing::debug!(
                    target: "witness_lib::network",
                    phase = "request_interception_resolved",
                    exchange_id,
                    action = "forward",
                    "request interception forwarded"
                );
                request
            }
            InterceptionResolution::Drop => {
                tracing::info!(
                    target: "witness_lib::network",
                    phase = "request_dropped",
                    exchange_id,
                    reason = "request_interception",
                    "request dropped by interception"
                );
                return Ok(None);
            }
            InterceptionResolution::Modify(raw) => {
                tracing::debug!(
                    target: "witness_lib::network",
                    phase = "request_modified",
                    exchange_id,
                    modified_bytes = raw.len(),
                    "request modified by interception"
                );
                parse_request(&raw)?
                    .ok_or_else(|| {
                        WitnessError::InvalidHttp("modified request is incomplete".into())
                    })?
                    .0
            }
        }
    } else {
        request
    };
    {
        let rules = state.settings.read().await.match_replace_rules.clone();
        if !rules.is_empty() {
            let before = serialize_request(&request).len();
            match_replace::apply_to_request(&mut request, &rules);
            let after = serialize_request(&request).len();
            if before != after {
                tracing::debug!(
                    target: "witness_lib::network",
                    phase = "request_match_replace_applied",
                    exchange_id,
                    before_bytes = before,
                    after_bytes = after,
                    "request match/replace rules applied"
                );
            }
        }
    }
    {
        let environment = state.proxy_environment.read().await.clone();
        if environment.enabled && !environment.variables.is_empty() {
            match crate::environment::apply_to_request(&request, &environment.variables) {
                Ok(rewritten) => request = rewritten,
                Err(error) => tracing::warn!(
                    target: "witness_lib::network",
                    phase = "request_environment_skipped",
                    exchange_id,
                    %error,
                    "active environment could not be applied; forwarding request unchanged"
                ),
            }
        }
    }
    let (host, port) = request_destination(&request, default_port)?;
    let path = request
        .uri()
        .path_and_query()
        .map(|value| value.as_str())
        .unwrap_or("/");
    let url = format!("{scheme}://{host}{path}");
    let request_method = request.method().clone();
    let method = request_method.to_string();
    let mut request = apply_request_action(ForwardAction::Forward(request))?;
    request.headers_mut().remove("proxy-connection");
    request
        .headers_mut()
        .insert(header::CONNECTION, HeaderValue::from_static("close"));
    let raw_request = serialize_request(&request);
    state.traffic_stats.record_sent(raw_request.len());

    let timeout_duration = state.upstream_timeout().await;
    let upstream_proxy = state.upstream_proxy().await;
    tracing::info!(
        target: "witness_lib::network",
        phase = "upstream_request_prepared",
        exchange_id,
        host = %host,
        port,
        method = %method,
        target = %logging::safe_url(url.as_str()),
        request_bytes = raw_request.len(),
        timeout_ms = timeout_duration.as_millis() as u64,
        route = if upstream_proxy.is_some() { "upstream_proxy" } else { "direct" },
        "upstream request prepared"
    );
    if request_would_loop(state, &host, port, upstream_proxy.as_ref()).await {
        tracing::warn!(
            target: "witness_lib::network",
            phase = "request_rejected",
            exchange_id,
            host = %host,
            port,
            reason = "addressed_to_proxy_listener",
            "request addressed to the proxy listener rejected"
        );
        let response = loop_detected_response();
        state
            .event_bus
            .publish_forward(ForwardEvent {
                id: exchange_id.to_string(),
                project_generation,
                method,
                url,
                host,
                ip: None,
                request: raw_request,
                response: serialize_response(&response),
                status: response.status().as_u16(),
                duration_ms: started.elapsed().as_millis() as u64,
            })
            .await;
        return Ok(Some(response));
    }
    let upstream_response = async {
        if tls && upstream_proxy.is_none() {
            let http3_port = {
                let origins = state.http3_origins.read().await;
                origins.get(&host).copied()
            };
            if let Some(http3_port) = http3_port {
                let idempotent = request_method.is_idempotent();
                let http3_timeout = if idempotent {
                    timeout_duration.min(HTTP3_HANDSHAKE_TIMEOUT)
                } else {
                    timeout_duration
                };
                tracing::debug!(
                    target: "witness_lib::network",
                    phase = "http3_attempt_started",
                    exchange_id,
                    host = %host,
                    port = http3_port,
                    timeout_ms = http3_timeout.as_millis() as u64,
                    "HTTP/3 upstream attempt started"
                );
                let request_sent = AtomicBool::new(false);
                let outcome = timeout(
                    http3_timeout,
                    send_http3_upstream_with_context(
                        state,
                        &request,
                        &host,
                        http3_port,
                        Some(exchange_id),
                        &request_sent,
                    ),
                )
                .await;
                let error = match outcome {
                    Ok(Ok(result)) => {
                        tracing::info!(
                            target: "witness_lib::network",
                            phase = "http3_selected",
                            exchange_id,
                            host = %host,
                            port = http3_port,
                            "HTTP/3 upstream request completed"
                        );
                        return Ok::<_, WitnessError>(result);
                    }
                    Ok(Err(error)) => error,
                    Err(_) => WitnessError::Proxy("upstream request timed out".into()),
                };
                state.http3_origins.write().await.remove(&host);
                let request_sent = request_sent.load(Ordering::Acquire);
                if !http3_may_fall_back(&request_method, request_sent) {
                    tracing::debug!(
                        target: "witness_lib::network",
                        phase = "http3_failed_after_send",
                        exchange_id,
                        %host,
                        method = %request_method,
                        error = %error,
                        "HTTP/3 upstream failed after the request was sent; not resending a non-idempotent request"
                    );
                    return Err(error);
                }
                tracing::debug!(
                    target: "witness_lib::network",
                    phase = "http3_fallback",
                    exchange_id,
                    %host,
                    error = %error,
                    request_sent,
                    "HTTP/3 upstream failed; falling back"
                );
            }
        }
        timeout(timeout_duration, async {
            tracing::debug!(
                target: "witness_lib::network",
                phase = "upstream_connect_started",
                exchange_id,
                host = %host,
                port,
                route = if upstream_proxy.is_some() { "upstream_proxy" } else { "direct" },
                "upstream connection started"
            );
            let stream = upstream::connect_with_context(
                upstream_proxy.as_ref(),
                &host,
                port,
                Some(exchange_id),
            )
            .await?;
            let _registration = OutboundRegistration::register(&stream);
            let ip = stream
                .peer_addr()
                .ok()
                .map(|address| address.ip().to_string());
            tracing::info!(
                target: "witness_lib::network",
                phase = "upstream_connected",
                exchange_id,
                host = %host,
                port,
                ip = ip.as_deref().unwrap_or("unknown"),
                "upstream TCP connection established"
            );
            if tls {
                let server_name = rustls::pki_types::ServerName::try_from(host.clone())
                    .map_err(|error| WitnessError::Tls(error.to_string()))?;
                let tls_config = {
                    let config = state.upstream_tls_config.read().await;
                    config.clone()
                };
                let connector = TlsConnector::from(tls_config);
                tracing::debug!(
                    target: "witness_lib::network",
                    phase = "upstream_tls_handshake_started",
                    exchange_id,
                    host = %host,
                    "upstream TLS handshake started"
                );
                let mut stream = connector
                    .connect(server_name, stream)
                    .await
                    .map_err(|error| crate::tls::handshake_error(&host, port, &error))?;
                let alpn = stream
                    .get_ref()
                    .1
                    .alpn_protocol()
                    .map(|protocol| String::from_utf8_lossy(protocol).into_owned())
                    .unwrap_or_else(|| "none".into());
                tracing::info!(
                    target: "witness_lib::network",
                    phase = "upstream_tls_handshake_completed",
                    exchange_id,
                    host = %host,
                    alpn = %alpn,
                    "upstream TLS handshake completed"
                );
                let response = if alpn == "h2" {
                    tracing::info!(
                        target: "witness_lib::network",
                        phase = "upstream_protocol_selected",
                        exchange_id,
                        protocol = "h2",
                        "HTTP/2 selected for upstream request"
                    );
                    send_http2_upstream_with_context(
                        stream,
                        request,
                        &host,
                        port,
                        Some(exchange_id),
                    )
                    .await?
                } else {
                    tracing::info!(
                        target: "witness_lib::network",
                        phase = "upstream_protocol_selected",
                        exchange_id,
                        protocol = "http/1.1",
                        "HTTP/1.1 selected for upstream request"
                    );
                    stream.write_all(&raw_request).await?;
                    tracing::debug!(
                        target: "witness_lib::network",
                        phase = "request_sent_upstream",
                        exchange_id,
                        protocol = "http/1.1",
                        request_bytes = raw_request.len(),
                        "request bytes sent upstream"
                    );
                    let raw = read_upstream_response(&mut stream, &request_method).await?;
                    tracing::debug!(
                        target: "witness_lib::network",
                        phase = "response_received_upstream",
                        exchange_id,
                        protocol = "http/1.1",
                        response_bytes = raw.len(),
                        "response bytes received upstream"
                    );
                    parse_response_for_method(&raw, &request_method)?
                        .ok_or_else(|| {
                            WitnessError::InvalidHttp("incomplete upstream response".into())
                        })?
                        .0
                };
                Ok::<_, WitnessError>((response, ip))
            } else {
                let mut stream = stream;
                tracing::info!(
                    target: "witness_lib::network",
                    phase = "upstream_protocol_selected",
                    exchange_id,
                    protocol = "http/1.1",
                    "HTTP/1.1 selected for upstream request"
                );
                stream.write_all(&raw_request).await?;
                tracing::debug!(
                    target: "witness_lib::network",
                    phase = "request_sent_upstream",
                    exchange_id,
                    protocol = "http/1.1",
                    request_bytes = raw_request.len(),
                    "request bytes sent upstream"
                );
                let raw = read_upstream_response(&mut stream, &request_method).await?;
                tracing::debug!(
                    target: "witness_lib::network",
                    phase = "response_received_upstream",
                    exchange_id,
                    protocol = "http/1.1",
                    response_bytes = raw.len(),
                    "response bytes received upstream"
                );
                let response = parse_response_for_method(&raw, &request_method)?
                    .ok_or_else(|| {
                        WitnessError::InvalidHttp("incomplete upstream response".into())
                    })?
                    .0;
                Ok::<_, WitnessError>((response, ip))
            }
        })
        .await
        .map_err(|_| WitnessError::Proxy("upstream request timed out".into()))?
    };

    let (mut response, upstream_ip) = tokio::select! {
        _ = cancellation.cancelled() => return Err(WitnessError::Cancelled),
        result = upstream_response => result?,
    };
    let (upstream_status, upstream_headers, upstream_body) = logging::response_metadata(&response);
    tracing::info!(
        target: "witness_lib::network",
        phase = "response_received_upstream",
        exchange_id,
        status = upstream_status,
        header_count = upstream_headers,
        body_bytes = upstream_body,
        ip = upstream_ip.as_deref().unwrap_or("unknown"),
        "upstream response received"
    );
    state
        .traffic_stats
        .record_received(serialize_response(&response).len());
    if tls {
        update_http3_origin(state, &host, port, response.headers()).await;
    }
    let compression_mode = state.settings.read().await.compression_mode.clone();
    response = apply_response_compression(response, &compression_mode)?;
    {
        let rules = state.settings.read().await.match_replace_rules.clone();
        if !rules.is_empty() {
            let before = serialize_response(&response).len();
            match_replace::apply_to_response(&mut response, &rules);
            let after = serialize_response(&response).len();
            if before != after {
                tracing::debug!(
                    target: "witness_lib::network",
                    phase = "response_match_replace_applied",
                    exchange_id,
                    before_bytes = before,
                    after_bytes = after,
                    "response match/replace rules applied"
                );
            }
        }
    }
    response.headers_mut().remove(header::CONNECTION);
    let response_content_type = response
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
        .to_string();
    if should_intercept(state, InterceptionKind::Response, &url, || {
        build_interception_context(
            &url,
            &host,
            upstream_ip.as_deref().unwrap_or_default(),
            scheme,
            request_method.as_str(),
            &response_content_type,
            response.headers(),
            response.body(),
            &raw_request,
            true,
        )
    })
    .await
    {
        let raw = serialize_response(&response);
        response = match state
            .interceptions
            .intercept_response(raw, raw_request.clone(), url.clone(), &state.event_bus)
            .await?
        {
            InterceptionResolution::Forward => {
                tracing::debug!(
                    target: "witness_lib::network",
                    phase = "response_interception_resolved",
                    exchange_id,
                    action = "forward",
                    "response interception forwarded"
                );
                response
            }
            InterceptionResolution::Drop => {
                tracing::info!(
                    target: "witness_lib::network",
                    phase = "response_dropped",
                    exchange_id,
                    reason = "response_interception",
                    "response dropped by interception"
                );
                return Ok(None);
            }
            InterceptionResolution::Modify(raw) => {
                tracing::debug!(
                    target: "witness_lib::network",
                    phase = "response_modified",
                    exchange_id,
                    modified_bytes = raw.len(),
                    "response modified by interception"
                );
                parse_response_for_method(&raw, &request_method)?
                    .ok_or_else(|| {
                        WitnessError::InvalidHttp("modified response is incomplete".into())
                    })?
                    .0
            }
        };
    }
    let status = response.status().as_u16();
    let response = apply_response_action(ForwardAction::Forward(response))?;
    let raw_response = serialize_response(&response);

    tracing::info!(
        target: "witness_lib::network",
        phase = "response_returned_to_client",
        exchange_id,
        method = %method,
        url = %logging::safe_url(url.as_str()),
        host = %host,
        ip = upstream_ip.as_deref().unwrap_or("unknown"),
        status,
        response_bytes = raw_response.len(),
        duration_ms = started.elapsed().as_millis() as u64,
        "request forwarded and response prepared for client"
    );
    state
        .event_bus
        .publish_forward(ForwardEvent {
            id: exchange_id.to_string(),
            project_generation,
            method,
            url,
            host,
            ip: upstream_ip,
            request: raw_request,
            response: raw_response.clone(),
            status,
            duration_ms: started.elapsed().as_millis() as u64,
        })
        .await;
    Ok(Some(response))
}

pub(crate) async fn send_http2_upstream<T>(
    stream: T,
    request: Request<Vec<u8>>,
    host: &str,
    port: u16,
) -> Result<Response<Vec<u8>>>
where
    T: AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    send_http2_upstream_with_context(stream, request, host, port, None).await
}

pub(crate) async fn send_http2_upstream_with_context<T>(
    stream: T,
    request: Request<Vec<u8>>,
    host: &str,
    port: u16,
    exchange_id: Option<&str>,
) -> Result<Response<Vec<u8>>>
where
    T: AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    let exchange_id = exchange_id.unwrap_or("untracked");
    let (method, target, header_count, body_bytes) = logging::request_metadata(&request);
    let started = Instant::now();
    tracing::info!(
        target: "witness_lib::network::http2",
        phase = "upstream_request_started",
        exchange_id,
        host,
        port,
        method = %method,
        target = %target,
        header_count,
        body_bytes,
        "HTTP/2 upstream request started"
    );
    let authority = request
        .uri()
        .authority()
        .map(|value| value.as_str().to_owned())
        .or_else(|| {
            request
                .headers()
                .get(header::HOST)
                .and_then(|value| value.to_str().ok())
                .map(str::to_owned)
        })
        .unwrap_or_else(|| format_authority(host, port, 443));
    let path = request
        .uri()
        .path_and_query()
        .map(|value| value.as_str())
        .unwrap_or("/");
    let uri: ::http::Uri = format!("https://{authority}{path}")
        .parse()
        .map_err(|error| WitnessError::InvalidHttp(format!("invalid HTTP/2 URI: {error}")))?;

    let (mut parts, body) = request.into_parts();
    parts.uri = uri;
    parts.version = ::http::Version::HTTP_2;
    remove_connection_headers(&mut parts.headers);
    parts.headers.remove(header::HOST);
    let request = Request::from_parts(parts, ());

    let (mut sender, connection) = h2::client::handshake(stream).await.map_err(http2_error)?;
    tracing::debug!(
        target: "witness_lib::network::http2",
        phase = "connection_handshake_completed",
        exchange_id,
        host,
        port,
        "HTTP/2 upstream connection handshake completed"
    );
    let driver = tokio::spawn(async move {
        if let Err(error) = connection.await {
            tracing::debug!(%error, "upstream HTTP/2 connection closed");
        }
    });

    let result = async {
        sender = sender.ready().await.map_err(http2_error)?;
        let end_stream = body.is_empty();
        let (response, mut request_body) = sender
            .send_request(request, end_stream)
            .map_err(http2_error)?;
        tracing::debug!(
            target: "witness_lib::network::http2",
            phase = "request_headers_sent",
            exchange_id,
            host,
            port,
            body_bytes,
            end_stream,
            "HTTP/2 upstream request headers sent"
        );
        if !end_stream {
            send_http2_body(&mut request_body, Bytes::from(body)).await?;
            tracing::debug!(
                target: "witness_lib::network::http2",
                phase = "request_body_sent",
                exchange_id,
                host,
                port,
                body_bytes,
                "HTTP/2 upstream request body sent"
            );
        }
        let response = response.await.map_err(http2_error)?;
        let status = response.status().as_u16();
        let response_headers = response.headers().len();
        let (mut parts, body) = response.into_parts();
        parts.version = ::http::Version::HTTP_2;
        let body = collect_http2_body(body).await?;
        tracing::debug!(
            target: "witness_lib::network::http2",
            phase = "response_body_received",
            exchange_id,
            host,
            port,
            status,
            header_count = response_headers,
            body_bytes = body.len(),
            "HTTP/2 upstream response body received"
        );
        Ok(Response::from_parts(parts, body))
    }
    .await;
    driver.abort();
    match &result {
        Ok(response) => tracing::info!(
            target: "witness_lib::network::http2",
            phase = "upstream_request_completed",
            exchange_id,
            host,
            port,
            status = response.status().as_u16(),
            response_bytes = serialize_response(response).len(),
            duration_ms = started.elapsed().as_millis() as u64,
            "HTTP/2 upstream request completed"
        ),
        Err(error) => tracing::warn!(
            target: "witness_lib::network::http2",
            phase = "upstream_request_failed",
            exchange_id,
            host,
            port,
            error = %error,
            duration_ms = started.elapsed().as_millis() as u64,
            "HTTP/2 upstream request failed"
        ),
    }
    result
}

const HTTP3_HANDSHAKE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(3);

fn http3_may_fall_back(method: &::http::Method, request_sent: bool) -> bool {
    method.is_idempotent() || !request_sent
}

async fn send_http3_upstream_with_context(
    state: &AppState,
    request: &Request<Vec<u8>>,
    host: &str,
    port: u16,
    exchange_id: Option<&str>,
    request_sent: &AtomicBool,
) -> Result<(Response<Vec<u8>>, Option<String>)> {
    let exchange_id = exchange_id.unwrap_or("untracked");
    let (method, target, header_count, body_bytes) = logging::request_metadata(request);
    let started = Instant::now();
    tracing::info!(
        target: "witness_lib::network::http3",
        phase = "upstream_request_started",
        exchange_id,
        host,
        port,
        method = %method,
        target = %target,
        header_count,
        body_bytes,
        "HTTP/3 upstream request started"
    );
    let address = tokio::net::lookup_host((host, port))
        .await?
        .next()
        .ok_or_else(|| WitnessError::Proxy(format!("HTTP/3 origin {host} did not resolve")))?;
    tracing::debug!(
        target: "witness_lib::network::http3",
        phase = "dns_resolved",
        exchange_id,
        host,
        port,
        address = %address,
        "HTTP/3 origin address resolved"
    );
    let bind_address = if address.is_ipv6() {
        "[::]:0".parse().expect("static IPv6 bind address")
    } else {
        "0.0.0.0:0".parse().expect("static IPv4 bind address")
    };
    let mut endpoint = quinn::Endpoint::client(bind_address)
        .map_err(|error| WitnessError::Proxy(format!("HTTP/3 endpoint error: {error}")))?;
    let mut tls_config = {
        let config = state.upstream_tls_config.read().await;
        config.as_ref().clone()
    };
    tls_config.alpn_protocols = vec![b"h3".to_vec()];
    let quic_crypto = quinn::crypto::rustls::QuicClientConfig::try_from(tls_config)
        .map_err(|error| WitnessError::Tls(format!("HTTP/3 TLS configuration error: {error}")))?;
    endpoint.set_default_client_config(quinn::ClientConfig::new(Arc::new(quic_crypto)));
    let connecting = endpoint
        .connect(address, host)
        .map_err(|error| WitnessError::Proxy(format!("HTTP/3 connection error: {error}")))?;
    let connection = timeout(HTTP3_HANDSHAKE_TIMEOUT, connecting)
        .await
        .map_err(|_| WitnessError::Proxy("HTTP/3 handshake timed out".into()))?
        .map_err(|error| WitnessError::Proxy(format!("HTTP/3 handshake error: {error}")))?;
    tracing::debug!(
        target: "witness_lib::network::http3",
        phase = "connection_handshake_completed",
        exchange_id,
        host,
        port,
        address = %address,
        "HTTP/3 QUIC handshake completed"
    );
    let quic = h3_quinn::Connection::new(connection);
    let (mut driver, mut sender) = h3::client::new(quic)
        .await
        .map_err(|error| WitnessError::Proxy(format!("HTTP/3 setup error: {error}")))?;
    let driver_task = tokio::spawn(async move {
        let error = poll_fn(|context| driver.poll_close(context)).await;
        tracing::debug!(%error, "upstream HTTP/3 connection closed");
    });

    let authority = request
        .uri()
        .authority()
        .map(|value| value.as_str().to_owned())
        .or_else(|| {
            request
                .headers()
                .get(header::HOST)
                .and_then(|value| value.to_str().ok())
                .map(str::to_owned)
        })
        .unwrap_or_else(|| format_authority(host, port, 443));
    let path = request
        .uri()
        .path_and_query()
        .map(|value| value.as_str())
        .unwrap_or("/");
    let uri: ::http::Uri = format!("https://{authority}{path}")
        .parse()
        .map_err(|error| WitnessError::InvalidHttp(format!("invalid HTTP/3 URI: {error}")))?;
    let mut builder = Request::builder()
        .method(request.method().clone())
        .uri(uri)
        .version(::http::Version::HTTP_3);
    let headers = builder
        .headers_mut()
        .ok_or_else(|| WitnessError::InvalidHttp("invalid HTTP/3 request builder".into()))?;
    *headers = request.headers().clone();
    remove_connection_headers(headers);
    headers.remove(header::HOST);
    let request_head = builder
        .body(())
        .map_err(|error| WitnessError::InvalidHttp(error.to_string()))?;
    let body = Bytes::copy_from_slice(request.body());

    let result =
        async {
            request_sent.store(true, Ordering::Release);
            let mut stream = sender
                .send_request(request_head)
                .await
                .map_err(|error| WitnessError::Proxy(format!("HTTP/3 request error: {error}")))?;
            tracing::debug!(
                target: "witness_lib::network::http3",
                phase = "request_headers_sent",
                exchange_id,
                host,
                port,
                body_bytes,
                "HTTP/3 request headers sent"
            );
            if !body.is_empty() {
                stream.send_data(body).await.map_err(|error| {
                    WitnessError::Proxy(format!("HTTP/3 body send error: {error}"))
                })?;
                tracing::debug!(
                    target: "witness_lib::network::http3",
                    phase = "request_body_sent",
                    exchange_id,
                    host,
                    port,
                    body_bytes,
                    "HTTP/3 request body sent"
                );
            }
            stream.finish().await.map_err(|error| {
                WitnessError::Proxy(format!("HTTP/3 request finish error: {error}"))
            })?;
            let response = stream
                .recv_response()
                .await
                .map_err(|error| WitnessError::Proxy(format!("HTTP/3 response error: {error}")))?;
            let status = response.status().as_u16();
            let response_headers = response.headers().len();
            let (mut parts, _) = response.into_parts();
            parts.version = ::http::Version::HTTP_3;
            let mut body = Vec::new();
            while let Some(mut chunk) = stream.recv_data().await.map_err(|error| {
                WitnessError::Proxy(format!("HTTP/3 body receive error: {error}"))
            })? {
                if body.len().saturating_add(chunk.remaining()) > MAX_MESSAGE_SIZE {
                    return Err(WitnessError::InvalidHttp(
                        "HTTP/3 message body exceeds 100 MiB".into(),
                    ));
                }
                while chunk.has_remaining() {
                    let length = chunk.remaining();
                    body.extend_from_slice(&chunk.copy_to_bytes(length));
                }
            }
            tracing::debug!(
                target: "witness_lib::network::http3",
                phase = "response_body_received",
                exchange_id,
                host,
                port,
                status,
                header_count = response_headers,
                body_bytes = body.len(),
                "HTTP/3 response body received"
            );
            Ok(Response::from_parts(parts, body))
        }
        .await;
    endpoint.close(quinn::VarInt::from_u32(0), b"request complete");
    driver_task.abort();
    match &result {
        Ok(response) => tracing::info!(
            target: "witness_lib::network::http3",
            phase = "upstream_request_completed",
            exchange_id,
            host,
            port,
            status = response.status().as_u16(),
            response_bytes = serialize_response(response).len(),
            duration_ms = started.elapsed().as_millis() as u64,
            "HTTP/3 upstream request completed"
        ),
        Err(error) => tracing::warn!(
            target: "witness_lib::network::http3",
            phase = "upstream_request_failed",
            exchange_id,
            host,
            port,
            error = %error,
            duration_ms = started.elapsed().as_millis() as u64,
            "HTTP/3 upstream request failed"
        ),
    }
    result.map(|response| (response, Some(address.ip().to_string())))
}

enum Http3Advertisement {
    Unchanged,
    Remove,
    Port(u16),
}

fn parse_http3_advertisement(
    headers: &::http::HeaderMap,
    origin_host: &str,
    default_port: u16,
) -> Http3Advertisement {
    for value in headers.get_all("alt-svc").iter() {
        let Ok(value) = value.to_str() else {
            continue;
        };
        if value.trim().eq_ignore_ascii_case("clear") {
            return Http3Advertisement::Remove;
        }
        for alternative in value.split(',') {
            let mut segments = alternative.split(';');
            let Some(service) = segments.next() else {
                continue;
            };
            let Some((protocol, authority)) = service.trim().split_once('=') else {
                continue;
            };
            if !protocol.trim().eq_ignore_ascii_case("h3") {
                continue;
            }
            if segments.any(|parameter| {
                parameter
                    .trim()
                    .split_once('=')
                    .is_some_and(|(name, value)| {
                        name.trim().eq_ignore_ascii_case("ma") && value.trim() == "0"
                    })
            }) {
                return Http3Advertisement::Remove;
            }
            let authority = authority.trim().trim_matches('"');
            let port = if let Some(port) = authority.strip_prefix(':') {
                port.parse().ok()
            } else if let Some((advertised_host, port)) = authority.rsplit_once(':') {
                advertised_host
                    .trim_matches(['[', ']'])
                    .eq_ignore_ascii_case(origin_host)
                    .then(|| port.parse().ok())
                    .flatten()
            } else if authority.is_empty() || authority.eq_ignore_ascii_case(origin_host) {
                Some(default_port)
            } else {
                None
            };
            if let Some(port) = port {
                return Http3Advertisement::Port(port);
            }
        }
    }
    Http3Advertisement::Unchanged
}

async fn update_http3_origin(
    state: &AppState,
    host: &str,
    default_port: u16,
    headers: &::http::HeaderMap,
) {
    match parse_http3_advertisement(headers, host, default_port) {
        Http3Advertisement::Unchanged => {}
        Http3Advertisement::Remove => {
            state.http3_origins.write().await.remove(host);
            tracing::info!(
                target: "witness_lib::network::http3",
                phase = "origin_advertisement_removed",
                host,
                "HTTP/3 origin advertisement removed"
            );
        }
        Http3Advertisement::Port(port) => {
            state
                .http3_origins
                .write()
                .await
                .insert(host.to_owned(), port);
            tracing::info!(
                target: "witness_lib::network::http3",
                phase = "origin_advertisement_updated",
                host,
                port,
                "HTTP/3 origin advertisement updated"
            );
        }
    }
}

async fn send_http2_body(stream: &mut h2::SendStream<Bytes>, mut body: Bytes) -> Result<()> {
    stream.reserve_capacity(body.remaining());
    while body.has_remaining() {
        let capacity = poll_fn(|context| stream.poll_capacity(context))
            .await
            .ok_or_else(|| WitnessError::Http2 {
                message: "stream closed while sending body".into(),
                client_cancelled: true,
            })?
            .map_err(http2_error)?;
        if capacity == 0 {
            continue;
        }
        let length = capacity.min(body.remaining());
        let chunk = body.split_to(length);
        stream
            .send_data(chunk, body.is_empty())
            .map_err(http2_error)?;
    }
    Ok(())
}

fn remove_connection_headers(headers: &mut ::http::HeaderMap) {
    let nominated: Vec<_> = headers
        .get_all(header::CONNECTION)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(','))
        .filter_map(|name| ::http::HeaderName::from_bytes(name.trim().as_bytes()).ok())
        .collect();
    for name in nominated {
        headers.remove(name);
    }
    for name in [
        header::CONNECTION,
        header::TRANSFER_ENCODING,
        header::UPGRADE,
        header::TE,
    ] {
        headers.remove(name);
    }
    headers.remove("proxy-connection");
    headers.remove("keep-alive");
    headers.remove("http2-settings");
}

fn format_authority(host: &str, port: u16, default_port: u16) -> String {
    let host = if host.contains(':') {
        format!("[{host}]")
    } else {
        host.to_owned()
    };
    if port == default_port {
        host
    } else {
        format!("{host}:{port}")
    }
}

fn http2_error(error: h2::Error) -> WitnessError {
    let client_cancelled = error.is_reset() || error.reason() == Some(h2::Reason::CANCEL);
    WitnessError::Http2 {
        message: error.to_string(),
        client_cancelled,
    }
}

pub fn apply_request_action(action: ForwardAction<Request<Vec<u8>>>) -> Result<Request<Vec<u8>>> {
    match action {
        ForwardAction::Forward(request) | ForwardAction::Modify(request) => Ok(request),
        ForwardAction::Drop => Err(WitnessError::Cancelled),
    }
}

pub fn apply_response_action(
    action: ForwardAction<Response<Vec<u8>>>,
) -> Result<Response<Vec<u8>>> {
    match action {
        ForwardAction::Forward(response) | ForwardAction::Modify(response) => Ok(response),
        ForwardAction::Drop => Err(WitnessError::Cancelled),
    }
}

async fn read_request<R>(stream: &mut R, buffer: &mut Vec<u8>) -> Result<Option<Request<Vec<u8>>>>
where
    R: AsyncRead + Unpin,
{
    let mut checked_len = 0;
    loop {
        if may_complete_message(buffer, checked_len) {
            if let Some((request, consumed)) = parse_request(buffer)? {
                buffer.drain(..consumed);
                return Ok(Some(request));
            }
        }
        checked_len = buffer.len();
        if buffer.len() >= MAX_MESSAGE_SIZE {
            return Err(WitnessError::InvalidHttp("request exceeds 100 MiB".into()));
        }
        let mut chunk = [0_u8; 16 * 1024];
        let read = stream.read(&mut chunk).await?;
        if read == 0 {
            return if buffer.is_empty() {
                Ok(None)
            } else {
                Err(WitnessError::InvalidHttp(
                    "unexpected end of request".into(),
                ))
            };
        }
        buffer.extend_from_slice(&chunk[..read]);
    }
}

async fn read_next_request<R>(
    stream: &mut R,
    buffer: &mut Vec<u8>,
    connection_id: &str,
) -> Result<Option<Request<Vec<u8>>>>
where
    R: AsyncRead + Unpin,
{
    if buffer.is_empty() {
        let mut chunk = [0_u8; 16 * 1024];
        let Ok(read) = timeout(CLIENT_IDLE_TIMEOUT, stream.read(&mut chunk)).await else {
            tracing::debug!(
                target: "witness_lib::network",
                phase = "client_idle_timeout",
                connection_id,
                "idle client connection closed"
            );
            return Ok(None);
        };
        let read = read?;
        if read == 0 {
            return Ok(None);
        }
        buffer.extend_from_slice(&chunk[..read]);
    }
    read_request(stream, buffer).await
}

async fn read_upstream_response<R>(
    stream: &mut R,
    request_method: &::http::Method,
) -> Result<Vec<u8>>
where
    R: AsyncRead + Unpin,
{
    Ok(
        read_upstream_response_with_remainder(stream, request_method)
            .await?
            .0,
    )
}

async fn read_upstream_response_with_remainder<R>(
    stream: &mut R,
    request_method: &::http::Method,
) -> Result<(Vec<u8>, Vec<u8>)>
where
    R: AsyncRead + Unpin,
{
    let mut output = Vec::new();
    let mut chunk = [0_u8; 16 * 1024];
    let mut checked_len = 0;
    let mut close_delimited = false;
    loop {
        if !close_delimited && may_complete_message(&output, checked_len) {
            if let Some((response, consumed)) = parse_response_for_method(&output, request_method)?
            {
                if response.status().is_informational()
                    && response.status() != StatusCode::SWITCHING_PROTOCOLS
                {
                    output.drain(..consumed);
                    checked_len = 0;
                    continue;
                }
                let explicitly_framed = request_method == ::http::Method::HEAD
                    || response.status().is_informational()
                    || response.status() == StatusCode::NO_CONTENT
                    || response.status() == StatusCode::NOT_MODIFIED
                    || response.headers().contains_key(header::CONTENT_LENGTH)
                    || is_chunked(response.headers());
                if explicitly_framed {
                    let remainder = output.split_off(consumed);
                    return Ok((output, remainder));
                }
                close_delimited = true;
            }
        }

        checked_len = output.len();
        let read = stream.read(&mut chunk).await?;
        if read == 0 {
            return Ok((output, Vec::new()));
        }
        if output.len().saturating_add(read) > MAX_MESSAGE_SIZE {
            return Err(WitnessError::InvalidHttp("response exceeds 100 MiB".into()));
        }
        output.extend_from_slice(&chunk[..read]);
    }
}

fn request_destination(request: &Request<Vec<u8>>, default_port: u16) -> Result<(String, u16)> {
    let authority = request
        .uri()
        .authority()
        .map(|value| value.as_str())
        .or_else(|| {
            request
                .headers()
                .get(header::HOST)
                .and_then(|value| value.to_str().ok())
        })
        .ok_or_else(|| WitnessError::InvalidHttp("request has no Host".into()))?;
    split_host_port(authority, default_port)
}

const LOOP_DETECTED_BODY: &[u8] =
    b"Witness refused this request because it would loop back to its own proxy listener";

fn loop_detected_response() -> Response<Vec<u8>> {
    Response::builder()
        .status(StatusCode::LOOP_DETECTED)
        .header(header::CONTENT_TYPE, "text/plain")
        .header(header::CONTENT_LENGTH, LOOP_DETECTED_BODY.len())
        .body(LOOP_DETECTED_BODY.to_vec())
        .expect("static loop detected response")
}

fn loop_detected_raw() -> Vec<u8> {
    let mut response = loop_detected_response();
    response
        .headers_mut()
        .insert(header::CONNECTION, HeaderValue::from_static("close"));
    serialize_response(&response)
}

#[derive(Clone, Copy, Debug)]
struct ListenerAddress {
    bind: Option<IpAddr>,
    port: u16,
}

impl ListenerAddress {
    async fn of(state: &AppState) -> Self {
        let proxy = state.proxy.read().await;
        Self {
            bind: proxy
                .bind_address
                .trim()
                .trim_start_matches('[')
                .trim_end_matches(']')
                .parse::<IpAddr>()
                .ok()
                .map(|ip| ip.to_canonical()),
            port: proxy.port,
        }
    }

    fn accepts(&self, ip: IpAddr) -> bool {
        let ip = match ip.to_canonical() {
            IpAddr::V4(ip) if ip.is_unspecified() => IpAddr::V4(Ipv4Addr::LOCALHOST),
            IpAddr::V6(ip) if ip.is_unspecified() => IpAddr::V6(Ipv6Addr::LOCALHOST),
            ip => ip,
        };
        match self.bind {
            Some(IpAddr::V4(bind)) if bind.is_unspecified() => ip.is_ipv4() && is_local_ip(ip),
            Some(bind) if bind.is_unspecified() => is_local_ip(ip),
            Some(bind) => ip == bind,
            None => is_local_ip(ip),
        }
    }
}

fn is_local_ip(ip: IpAddr) -> bool {
    let ip = ip.to_canonical();
    ip.is_loopback()
        || ip.is_unspecified()
        || std::net::UdpSocket::bind(SocketAddr::new(ip, 0)).is_ok()
}

fn parse_ipv4_loose(host: &str) -> Option<Ipv4Addr> {
    let parts: Vec<&str> = host.split('.').collect();
    if parts.is_empty() || parts.len() > 4 {
        return None;
    }
    let mut values = Vec::with_capacity(parts.len());
    for part in &parts {
        let (digits, radix) =
            if let Some(hex) = part.strip_prefix("0x").or_else(|| part.strip_prefix("0X")) {
                (hex, 16)
            } else if part.len() > 1 && part.starts_with('0') {
                (&part[1..], 8)
            } else {
                (*part, 10)
            };
        if digits.is_empty() && radix != 16 {
            return None;
        }
        let value = if digits.is_empty() {
            0
        } else {
            u32::from_str_radix(digits, radix).ok()?
        };
        values.push(value);
    }
    let (last, leading) = values.split_last()?;
    if leading.iter().any(|value| *value > 0xff) {
        return None;
    }
    let remaining_bits = 8 * (4 - leading.len() as u32);
    if remaining_bits < 32 && *last >= 1 << remaining_bits {
        return None;
    }
    let address = leading
        .iter()
        .enumerate()
        .fold(*last, |address, (index, value)| {
            address | (value << (24 - 8 * index as u32))
        });
    Some(Ipv4Addr::from(address))
}

async fn host_addresses(host: &str, port: u16) -> Vec<IpAddr> {
    let host = host.trim().trim_start_matches('[').trim_end_matches(']');
    let host = host.strip_suffix('.').unwrap_or(host);
    if let Ok(ip) = host.parse::<IpAddr>() {
        return vec![ip];
    }
    if let Some(ip) = parse_ipv4_loose(host) {
        return vec![IpAddr::V4(ip)];
    }
    let lowercase = host.to_ascii_lowercase();
    if lowercase == "localhost" || lowercase.ends_with(".localhost") {
        return vec![
            IpAddr::V4(Ipv4Addr::LOCALHOST),
            IpAddr::V6(Ipv6Addr::LOCALHOST),
        ];
    }
    match timeout(
        LOOP_CHECK_RESOLVE_TIMEOUT,
        tokio::net::lookup_host((host, port)),
    )
    .await
    {
        Ok(Ok(addresses)) => addresses.map(|address| address.ip()).collect(),
        _ => Vec::new(),
    }
}

const LOOP_CHECK_RESOLVE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

async fn destination_reaches_listener(host: &str, port: u16, listener: ListenerAddress) -> bool {
    port == listener.port
        && host_addresses(host, port)
            .await
            .into_iter()
            .any(|ip| listener.accepts(ip))
}

async fn request_would_loop(
    state: &AppState,
    host: &str,
    port: u16,
    route: Option<&crate::state::UpstreamProxyConfig>,
) -> bool {
    let listener = ListenerAddress::of(state).await;
    let Some(proxy) = route else {
        return destination_reaches_listener(host, port, listener).await;
    };
    if proxy.port != listener.port && port != listener.port {
        return false;
    }
    let proxy_addresses = host_addresses(&proxy.host, proxy.port).await;
    if proxy.port == listener.port && proxy_addresses.iter().any(|ip| listener.accepts(*ip)) {
        return true;
    }
    proxy_addresses.iter().any(|ip| is_local_ip(*ip))
        && destination_reaches_listener(host, port, listener).await
}

static LOCAL_OUTBOUND_CONNECTIONS: OnceLock<Mutex<HashSet<(SocketAddr, SocketAddr)>>> =
    OnceLock::new();

fn local_outbound_connections() -> &'static Mutex<HashSet<(SocketAddr, SocketAddr)>> {
    LOCAL_OUTBOUND_CONNECTIONS.get_or_init(|| Mutex::new(HashSet::new()))
}

fn canonical_socket_address(address: SocketAddr) -> SocketAddr {
    SocketAddr::new(address.ip().to_canonical(), address.port())
}

struct OutboundRegistration(Option<(SocketAddr, SocketAddr)>);

impl OutboundRegistration {
    fn register(stream: &TcpStream) -> Self {
        let (Ok(local), Ok(remote)) = (stream.local_addr(), stream.peer_addr()) else {
            return Self(None);
        };
        let (local, remote) = (
            canonical_socket_address(local),
            canonical_socket_address(remote),
        );
        if !remote.ip().is_loopback() && local.ip() != remote.ip() {
            return Self(None);
        }
        if let Ok(mut connections) = local_outbound_connections().lock() {
            connections.insert((local, remote));
        }
        Self(Some((local, remote)))
    }
}

impl Drop for OutboundRegistration {
    fn drop(&mut self) {
        if let Some(entry) = self.0.take() {
            if let Ok(mut connections) = local_outbound_connections().lock() {
                connections.remove(&entry);
            }
        }
    }
}

fn is_own_outbound_connection(peer: SocketAddr, local: SocketAddr) -> bool {
    let entry = (
        canonical_socket_address(peer),
        canonical_socket_address(local),
    );
    local_outbound_connections()
        .lock()
        .is_ok_and(|connections| connections.contains(&entry))
}

pub(crate) fn split_host_port(authority: &str, default_port: u16) -> Result<(String, u16)> {
    if authority.starts_with('[') {
        let end = authority
            .find(']')
            .ok_or_else(|| WitnessError::InvalidHttp("invalid IPv6 authority".into()))?;
        let host = authority[1..end].to_string();
        let port = authority[end + 1..]
            .strip_prefix(':')
            .map(|value| value.parse())
            .transpose()
            .map_err(|_| WitnessError::InvalidHttp("invalid port".into()))?
            .unwrap_or(default_port);
        return Ok((host, port));
    }
    match authority.rsplit_once(':') {
        Some((host, port)) if !host.contains(':') => Ok((
            host.to_string(),
            port.parse()
                .map_err(|_| WitnessError::InvalidHttp("invalid port".into()))?,
        )),
        _ => Ok((authority.to_string(), default_port)),
    }
}

pub fn gateway_timeout_response() -> Response<Vec<u8>> {
    Response::builder()
        .status(StatusCode::GATEWAY_TIMEOUT)
        .body(b"Gateway Timeout".to_vec())
        .expect("static gateway timeout response")
}

#[cfg(test)]
mod tests {
    use rustls::{pki_types::ServerName, ClientConfig, RootCertStore};
    use tempfile::TempDir;
    use tokio::sync::mpsc;

    use super::*;
    use crate::{
        event_bus::EventCategory,
        http::parse_response,
        scope::ScopeEntry,
        state::{MatchReplaceRule, UpstreamProxyConfig},
    };

    const OK_RESPONSE: &[u8] =
        b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 15\r\n\r\n{\"users\":[42]}\n";

    /// Reads one complete HTTP request from `stream` and returns its raw bytes.
    async fn read_raw_request<S: AsyncRead + Unpin>(stream: &mut S) -> Option<Vec<u8>> {
        let mut buffer = Vec::new();
        let mut chunk = [0_u8; 4096];
        loop {
            if let Ok(Some((_, consumed))) = parse_request(&buffer) {
                buffer.truncate(consumed);
                return Some(buffer);
            }
            let read = stream.read(&mut chunk).await.ok()?;
            if read == 0 {
                return None;
            }
            buffer.extend_from_slice(&chunk[..read]);
        }
    }

    /// Reads one complete HTTP response from `stream`.
    async fn read_response<S: AsyncRead + Unpin>(stream: &mut S) -> Response<Vec<u8>> {
        let mut buffer = Vec::new();
        let mut chunk = [0_u8; 4096];
        loop {
            if let Some((response, _)) = parse_response(&buffer).expect("valid HTTP response") {
                return response;
            }
            let read = stream.read(&mut chunk).await.expect("read response");
            assert!(read > 0, "connection closed before a complete response");
            buffer.extend_from_slice(&chunk[..read]);
        }
    }

    fn header_line(raw: &[u8], name: &str) -> Option<String> {
        let prefix = format!("{}:", name.to_ascii_lowercase());
        String::from_utf8_lossy(raw)
            .lines()
            .find(|line| line.to_ascii_lowercase().starts_with(&prefix))
            .map(|line| line[prefix.len()..].trim().to_owned())
    }

    fn client_trusting(authority: &CertificateAuthority) -> Arc<ClientConfig> {
        crate::tls::ensure_crypto_provider();
        let mut roots = RootCertStore::empty();
        roots.add(authority.ca_der()).expect("trust authority");
        Arc::new(
            ClientConfig::builder()
                .with_root_certificates(roots)
                .with_no_client_auth(),
        )
    }

    fn new_authority() -> (TempDir, Arc<CertificateAuthority>) {
        let directory = tempfile::tempdir().expect("create certificate directory");
        let authority =
            CertificateAuthority::load_or_create(directory.path()).expect("create authority");
        (directory, authority)
    }

    /// An origin server that answers every request with the same response and reports
    /// the raw requests it receives.
    struct Origin {
        address: SocketAddr,
        requests: mpsc::UnboundedReceiver<Vec<u8>>,
    }

    impl Origin {
        async fn start(response: &'static [u8]) -> Self {
            Self::serve(response, None).await
        }

        async fn start_tls(response: &'static [u8], authority: Arc<CertificateAuthority>) -> Self {
            Self::serve(response, Some(TlsAcceptor::from(authority.server_config()))).await
        }

        async fn serve(response: &'static [u8], tls: Option<TlsAcceptor>) -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind origin");
            let address = listener.local_addr().expect("origin address");
            let (sender, requests) = mpsc::unbounded_channel();
            tokio::spawn(async move {
                while let Ok((stream, _)) = listener.accept().await {
                    let (sender, tls) = (sender.clone(), tls.clone());
                    tokio::spawn(async move {
                        match tls {
                            Some(acceptor) => {
                                if let Ok(mut stream) = acceptor.accept(stream).await {
                                    Self::answer(&mut stream, response, &sender).await;
                                    let _ = stream.shutdown().await;
                                }
                            }
                            None => {
                                let mut stream = stream;
                                Self::answer(&mut stream, response, &sender).await;
                            }
                        }
                    });
                }
            });
            Self { address, requests }
        }

        async fn answer<S: AsyncRead + AsyncWrite + Unpin>(
            stream: &mut S,
            response: &[u8],
            sender: &mpsc::UnboundedSender<Vec<u8>>,
        ) {
            if let Some(request) = read_raw_request(stream).await {
                let _ = sender.send(request);
                let _ = stream.write_all(response).await;
            }
        }

        fn port(&self) -> u16 {
            self.address.port()
        }

        async fn next_request(&mut self) -> Vec<u8> {
            self.requests
                .recv()
                .await
                .expect("origin received a request")
        }
    }

    async fn run_engine(state: &AppState) -> (SocketAddr, CancellationToken) {
        state.proxy.write().await.port = 0;
        let cancellation = CancellationToken::new();
        let mut events = state.event_bus.subscribe(Some(EventCategory::Proxy));
        tokio::spawn(ProxyEngine::run(state.clone(), cancellation.clone()));
        loop {
            if let Event::Proxy(ProxyEvent::Started { address }) =
                events.recv().await.expect("receive proxy event")
            {
                return (address.parse().expect("listener address"), cancellation);
            }
        }
    }

    /// A proxy listening on an ephemeral loopback port with its own certificate authority.
    struct TestProxy {
        state: AppState,
        address: SocketAddr,
        authority: Arc<CertificateAuthority>,
        cancellation: CancellationToken,
        _certificates: TempDir,
    }

    impl TestProxy {
        async fn start() -> Self {
            Self::start_with(AppState::new()).await
        }

        async fn start_with(state: AppState) -> Self {
            let (certificates, authority) = new_authority();
            *state.certificate_authority.write().await = Some(authority.clone());
            let (address, cancellation) = run_engine(&state).await;
            Self {
                state,
                address,
                authority,
                cancellation,
                _certificates: certificates,
            }
        }

        async fn connect(&self) -> TcpStream {
            TcpStream::connect(self.address)
                .await
                .expect("connect to proxy")
        }

        async fn send(&self, raw_request: &str) -> Response<Vec<u8>> {
            let mut client = self.connect().await;
            client
                .write_all(raw_request.as_bytes())
                .await
                .expect("write request");
            read_response(&mut client).await
        }

        /// Opens a CONNECT tunnel to `host:port` and returns the client stream once the
        /// proxy has acknowledged it.
        async fn open_tunnel(&self, host: &str, port: u16) -> TcpStream {
            let mut client = self.connect().await;
            client
                .write_all(
                    format!("CONNECT {host}:{port} HTTP/1.1\r\nHost: {host}:{port}\r\n\r\n")
                        .as_bytes(),
                )
                .await
                .expect("write CONNECT");
            let acknowledgement = read_response(&mut client).await;
            assert_eq!(acknowledgement.status(), StatusCode::OK);
            client
        }

        async fn enable_interception(&self, mode: &str) {
            self.state.proxy.write().await.intercepting = true;
            self.state.settings.write().await.proxy_intercept_mode = mode.into();
            self.state.interceptions.set_enabled(true).await;
        }
    }

    impl Drop for TestProxy {
        fn drop(&mut self) {
            self.cancellation.cancel();
        }
    }

    fn get(url: &str, host: &str) -> String {
        format!("GET {url} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n")
    }

    fn get_from(origin: &Origin, path: &str) -> String {
        get(
            &format!("http://127.0.0.1:{}{path}", origin.port()),
            &format!("127.0.0.1:{}", origin.port()),
        )
    }

    mod split_host_port {
        use super::*;

        #[test]
        fn separates_the_host_from_the_port() {
            let cases = [
                ("host with port", "example.com:8080", ("example.com", 8080)),
                ("host without port", "example.com", ("example.com", 443)),
                ("IPv4 address", "192.0.2.1:80", ("192.0.2.1", 80)),
                (
                    "bracketed IPv6 with port",
                    "[2001:db8::1]:8443",
                    ("2001:db8::1", 8443),
                ),
                (
                    "bracketed IPv6 without port",
                    "[2001:db8::1]",
                    ("2001:db8::1", 443),
                ),
                ("bare IPv6", "2001:db8::1", ("2001:db8::1", 443)),
            ];

            for (name, authority, (host, port)) in cases {
                let parsed = split_host_port(authority, 443).expect(name);

                assert_eq!(parsed, (host.to_owned(), port), "{name}");
            }
        }

        #[test]
        fn rejects_a_malformed_authority() {
            let cases = [
                ("non-numeric port", "example.com:https"),
                ("port out of range", "example.com:65536"),
                ("empty port", "example.com:"),
                ("unclosed IPv6 bracket", "[2001:db8::1"),
                ("non-numeric IPv6 port", "[2001:db8::1]:https"),
            ];

            for (name, authority) in cases {
                assert!(split_host_port(authority, 443).is_err(), "{name}");
            }
        }
    }

    fn context_for(url: &str, content_type: &str) -> InterceptionContext {
        build_interception_context(
            url,
            "api.example.com",
            "",
            "https",
            "GET",
            content_type,
            &::http::HeaderMap::new(),
            b"",
            b"",
            false,
        )
    }

    mod matches_content_type_filters {
        use super::*;

        #[test]
        fn recognises_a_category_by_extension_or_mime_type() {
            let cases = [
                (
                    "script by extension",
                    "javascript",
                    "https://api.example.com/app.mjs",
                    "",
                ),
                (
                    "script by MIME type",
                    "javascript",
                    "https://api.example.com/bundle",
                    "text/javascript; charset=utf-8",
                ),
                (
                    "extension before a query string",
                    "css",
                    "https://api.example.com/site.css?v=3",
                    "",
                ),
                (
                    "JSON by MIME type",
                    "json",
                    "https://api.example.com/users",
                    "application/json",
                ),
                (
                    "image by MIME type",
                    "images",
                    "https://api.example.com/avatar",
                    "image/webp",
                ),
                (
                    "PDF by extension",
                    "documents",
                    "https://api.example.com/report.pdf",
                    "",
                ),
            ];

            for (name, filter, url, content_type) in cases {
                let context = context_for(url, content_type);

                assert!(
                    matches_content_type_filters(&[filter.into()], &context),
                    "{name}"
                );
            }
        }

        #[test]
        fn rejects_content_of_an_unselected_category() {
            let stylesheet = context_for("https://api.example.com/site.css", "text/css");

            assert!(!matches_content_type_filters(
                &["javascript".into(), "json".into()],
                &stylesheet
            ));
        }

        #[test]
        fn other_matches_only_content_outside_every_category() {
            let binary = context_for("https://api.example.com/export", "application/octet-stream");
            let json = context_for("https://api.example.com/users", "application/json");

            assert!(matches_content_type_filters(&["other".into()], &binary));
            assert!(!matches_content_type_filters(&["other".into()], &json));
        }

        #[test]
        fn matches_everything_when_no_filter_is_selected() {
            let binary = context_for("https://api.example.com/export", "application/octet-stream");

            assert!(matches_content_type_filters(&[], &binary));
        }
    }

    fn rule(
        operator: &str,
        match_type: &str,
        relationship: &str,
        condition: &str,
    ) -> InterceptionRule {
        InterceptionRule {
            id: format!("{match_type}-{relationship}"),
            enabled: true,
            operator: operator.into(),
            match_type: match_type.into(),
            relationship: relationship.into(),
            condition: condition.into(),
        }
    }

    mod rules_match {
        use super::*;

        const ACCOUNT_URL: &str = "https://api.example.com/account";

        fn matching(operator: &str) -> InterceptionRule {
            rule(operator, "url", "contains", "account")
        }

        fn failing(operator: &str) -> InterceptionRule {
            rule(operator, "url", "contains", "billing")
        }

        #[test]
        fn matches_everything_when_no_rule_is_enabled() {
            let disabled = InterceptionRule {
                enabled: false,
                ..failing("and")
            };
            let context = context_for(ACCOUNT_URL, "");

            assert!(rules_match(&[], &context));
            assert!(rules_match(&[disabled], &context));
        }

        #[test]
        fn combines_rules_left_to_right_without_operator_precedence() {
            let context = context_for(ACCOUNT_URL, "");
            let cases = [
                (
                    "and needs both",
                    vec![matching("and"), failing("and")],
                    false,
                ),
                (
                    "or needs either",
                    vec![failing("and"), matching("or")],
                    true,
                ),
                (
                    "(match or fail) and fail",
                    vec![matching("and"), failing("or"), failing("and")],
                    false,
                ),
            ];

            for (name, rules, expected) in cases {
                assert_eq!(rules_match(&rules, &context), expected, "{name}");
            }
        }

        #[test]
        fn matches_regex_conditions_case_insensitively() {
            let context = context_for("https://api.example.com/Account/Settings", "");

            assert!(rules_match(
                &[rule("and", "url", "matches", "/account/\\w+$")],
                &context
            ));
        }

        #[test]
        fn treats_a_contains_condition_as_comma_separated_alternatives() {
            let context = context_for("https://api.example.com/admin/users", "");

            assert!(rules_match(
                &[rule("and", "url", "contains", "login, admin")],
                &context
            ));
        }

        #[test]
        fn never_matches_with_an_invalid_or_overlong_regex() {
            let context = context_for(ACCOUNT_URL, "");
            let overlong = format!("account{}", ".?".repeat(MAX_REGEX_LEN));

            for (name, pattern) in [("invalid", "account("), ("overlong", overlong.as_str())] {
                assert!(
                    !rules_match(&[rule("and", "url", "matches", pattern)], &context),
                    "{name}"
                );
            }
        }

        #[test]
        fn never_matches_an_unknown_field_or_relationship() {
            let context = context_for(ACCOUNT_URL, "");

            assert!(!rules_match(
                &[rule("and", "fragment", "contains", "account")],
                &context
            ));
            assert!(!rules_match(
                &[rule("and", "url", "startsWith", "https")],
                &context
            ));
        }

        #[test]
        fn follows_the_scope_decision_for_scope_rules() {
            let mut context = context_for(ACCOUNT_URL, "");
            context.in_scope = true;

            assert!(rules_match(
                &[rule("and", "inScope", "isInScope", "")],
                &context
            ));
            assert!(!rules_match(
                &[rule("and", "inScope", "isNotInScope", "")],
                &context
            ));
        }

        #[test]
        fn reads_response_cookie_names_without_set_cookie_attributes() {
            let mut headers = ::http::HeaderMap::new();
            headers.insert(
                header::SET_COOKIE,
                HeaderValue::from_static("session=0f3a9c; Path=/; HttpOnly"),
            );
            let context = build_interception_context(
                ACCOUNT_URL,
                "api.example.com",
                "",
                "https",
                "GET",
                "",
                &headers,
                b"",
                b"",
                true,
            );

            assert!(rules_match(
                &[rule("and", "cookieName", "contains", "session")],
                &context
            ));
            assert!(!rules_match(
                &[rule("and", "cookieName", "contains", "Path")],
                &context
            ));
        }

        #[test]
        fn decodes_parameters_from_the_query_string_or_a_form_body() {
            let body = b"email=user%40example.com&remember=true";
            let raw = [
                &b"POST /login?next=%2Faccount HTTP/1.1\r\nHost: api.example.com\r\n"[..],
                &b"Content-Type: application/x-www-form-urlencoded\r\n\r\n"[..],
                &body[..],
            ]
            .concat();
            let context = build_interception_context(
                "https://api.example.com/login?next=%2Faccount",
                "api.example.com",
                "",
                "https",
                "POST",
                "application/x-www-form-urlencoded",
                &::http::HeaderMap::new(),
                body,
                &raw,
                false,
            );

            for value in ["/account", "user@example.com"] {
                assert!(
                    rules_match(&[rule("and", "paramValue", "contains", value)], &context),
                    "{value}"
                );
            }
        }

        #[test]
        fn ignores_parameters_in_a_body_that_is_not_form_encoded() {
            let body = b"email=user%40example.com";
            let raw = [
                &b"POST /login HTTP/1.1\r\nHost: api.example.com\r\nContent-Type: text/plain\r\n\r\n"[..],
                &body[..],
            ]
            .concat();
            let context = build_interception_context(
                "https://api.example.com/login",
                "api.example.com",
                "",
                "https",
                "POST",
                "text/plain",
                &::http::HeaderMap::new(),
                body,
                &raw,
                false,
            );

            assert!(!rules_match(
                &[rule("and", "paramName", "contains", "email")],
                &context
            ));
        }
    }

    mod should_intercept {
        use super::*;

        async fn state_intercepting(mode: &str) -> AppState {
            let state = AppState::new();
            state.proxy.write().await.intercepting = true;
            state.settings.write().await.proxy_intercept_mode = mode.into();
            state
        }

        async fn decide(state: &AppState, kind: InterceptionKind, domain: &str) -> bool {
            let url = format!("https://{domain}/account");
            should_intercept(state, kind, &url, || InterceptionContext {
                domain: domain.into(),
                ..context_for(&url, "application/json")
            })
            .await
        }

        #[tokio::test]
        async fn holds_nothing_while_interception_is_off() {
            let state = state_intercepting("requestsAndResponses").await;
            state.proxy.write().await.intercepting = false;

            let decision = decide(&state, InterceptionKind::Request, "api.example.com").await;

            assert!(!decision);
        }

        #[tokio::test]
        async fn holds_only_the_directions_selected_by_the_mode() {
            let cases = [
                ("allRequests", true, false),
                ("allResponses", false, true),
                ("requestsAndResponses", true, true),
                ("none", false, false),
            ];

            for (mode, requests, responses) in cases {
                let state = state_intercepting(mode).await;

                let request = decide(&state, InterceptionKind::Request, "api.example.com").await;
                let response = decide(&state, InterceptionKind::Response, "api.example.com").await;

                assert_eq!((request, response), (requests, responses), "{mode}");
            }
        }

        #[tokio::test]
        async fn holds_only_in_scope_hosts_when_limited_to_scope() {
            let state = state_intercepting("allRequests").await;
            state.settings.write().await.intercept_in_scope_only = true;
            let target = ScopeEntry {
                id: 1,
                pattern: "api.example.com".into(),
                is_regex: false,
                include_subdomains: false,
                is_in_scope: true,
            };
            state
                .scope
                .add(target, &state.event_bus)
                .await
                .expect("add scope entry");

            let in_scope = decide(&state, InterceptionKind::Request, "api.example.com").await;
            let out_of_scope = decide(&state, InterceptionKind::Request, "other.example.com").await;

            assert!(in_scope);
            assert!(!out_of_scope);
        }

        #[tokio::test]
        async fn skips_content_types_excluded_by_the_filter() {
            let state = state_intercepting("allResponses").await;
            state.settings.write().await.intercept_content_types = vec!["html".into()];

            let decision = decide(&state, InterceptionKind::Response, "api.example.com").await;

            assert!(!decision);
        }
    }

    mod parse_http3_advertisement {
        use super::*;

        fn advertisement(alt_svc: &str) -> Http3Advertisement {
            let mut headers = ::http::HeaderMap::new();
            headers.insert(
                "alt-svc",
                HeaderValue::from_str(alt_svc).expect("header value"),
            );
            parse_http3_advertisement(&headers, "api.example.com", 443)
        }

        #[test]
        fn adopts_an_h3_alternative_on_the_same_host() {
            let cases = [
                ("port only", r#"h3=":8443"; ma=86400"#, 8443),
                ("same host and port", r#"h3="api.example.com:8443""#, 8443),
                ("same host without port", r#"h3="api.example.com""#, 443),
                ("listed after h2", r#"h2=":443", h3=":8443""#, 8443),
            ];

            for (name, alt_svc, expected) in cases {
                assert!(
                    matches!(advertisement(alt_svc), Http3Advertisement::Port(port) if port == expected),
                    "{name}"
                );
            }
        }

        #[test]
        fn ignores_alternatives_on_another_host_or_protocol() {
            let cases = [
                ("another host", r#"h3="cdn.example.com:443""#),
                ("HTTP/2 only", r#"h2=":443""#),
                ("no authority", "h3"),
            ];

            for (name, alt_svc) in cases {
                assert!(
                    matches!(advertisement(alt_svc), Http3Advertisement::Unchanged),
                    "{name}"
                );
            }
        }

        #[test]
        fn removes_the_origin_when_the_advertisement_is_withdrawn() {
            for (name, alt_svc) in [("clear", "clear"), ("zero max age", r#"h3=":443"; ma=0"#)] {
                assert!(
                    matches!(advertisement(alt_svc), Http3Advertisement::Remove),
                    "{name}"
                );
            }
        }
    }

    mod http3_may_fall_back {
        use super::*;
        use ::http::Method;

        #[test]
        fn resends_over_tcp_only_when_a_repeat_is_safe() {
            let cases = [
                ("GET after sending", Method::GET, true, true),
                ("PUT after sending", Method::PUT, true, true),
                ("POST after sending", Method::POST, true, false),
                ("POST before sending", Method::POST, false, true),
            ];

            for (name, method, request_sent, expected) in cases {
                assert_eq!(
                    http3_may_fall_back(&method, request_sent),
                    expected,
                    "{name}"
                );
            }
        }
    }

    mod request_would_loop {
        use super::*;

        const LISTENER_PORT: u16 = 8080;

        async fn listener_state() -> AppState {
            let state = AppState::new();
            {
                let mut proxy = state.proxy.write().await;
                proxy.bind_address = "127.0.0.1".into();
                proxy.port = LISTENER_PORT;
            }
            state
        }

        fn upstream_proxy(host: &str, port: u16) -> UpstreamProxyConfig {
            UpstreamProxyConfig {
                enabled: true,
                host: host.into(),
                port,
                ..UpstreamProxyConfig::default()
            }
        }

        #[tokio::test]
        async fn detects_every_loopback_spelling_of_the_listener() {
            let state = listener_state().await;
            let spellings = [
                "127.0.0.1",
                "localhost",
                "LOCALHOST.",
                "app.localhost",
                "127.1",
                "2130706433",
                "0x7f.0.0.1",
                "0177.0.0.1",
                "[::ffff:127.0.0.1]",
            ];

            for host in spellings {
                assert!(
                    request_would_loop(&state, host, LISTENER_PORT, None).await,
                    "{host}"
                );
            }
        }

        #[tokio::test]
        async fn allows_another_port_on_the_same_machine() {
            let state = listener_state().await;

            assert!(!request_would_loop(&state, "localhost", 3000, None).await);
        }

        #[tokio::test]
        async fn detects_an_upstream_proxy_that_points_at_the_listener() {
            let state = listener_state().await;
            let route = upstream_proxy("127.0.0.1", LISTENER_PORT);

            assert!(request_would_loop(&state, "api.example.com", 443, Some(&route)).await);
        }

        #[tokio::test]
        async fn detects_a_local_upstream_proxy_asked_to_reach_the_listener() {
            let state = listener_state().await;
            let route = upstream_proxy("127.0.0.1", 3128);

            assert!(request_would_loop(&state, "localhost", LISTENER_PORT, Some(&route)).await);
        }

        #[tokio::test]
        async fn allows_a_remote_upstream_proxy_to_reach_its_own_localhost() {
            let state = listener_state().await;
            let route = upstream_proxy("192.0.2.1", 3128);

            assert!(!request_would_loop(&state, "localhost", LISTENER_PORT, Some(&route)).await);
        }
    }

    mod proxy_engine {
        use super::*;

        #[tokio::test]
        async fn returns_the_upstream_response_to_the_client() {
            let origin = Origin::start(OK_RESPONSE).await;
            let proxy = TestProxy::start().await;

            let response = proxy.send(&get_from(&origin, "/users")).await;

            assert_eq!(response.status(), StatusCode::OK);
            assert_eq!(response.body(), b"{\"users\":[42]}\n");
        }

        #[tokio::test]
        async fn sends_the_request_upstream_in_origin_form() {
            let mut origin = Origin::start(OK_RESPONSE).await;
            let proxy = TestProxy::start().await;

            proxy.send(&get_from(&origin, "/users?page=2")).await;

            let forwarded = origin.next_request().await;
            assert!(forwarded.starts_with(b"GET /users?page=2 HTTP/1.1\r\n"));
        }

        #[tokio::test]
        async fn removes_the_proxy_connection_header_before_forwarding() {
            let mut origin = Origin::start(OK_RESPONSE).await;
            let proxy = TestProxy::start().await;
            let request = format!(
                "GET http://127.0.0.1:{port}/users HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nProxy-Connection: keep-alive\r\nConnection: close\r\n\r\n",
                port = origin.port()
            );

            proxy.send(&request).await;

            let forwarded = origin.next_request().await;
            assert_eq!(header_line(&forwarded, "proxy-connection"), None);
        }

        #[tokio::test]
        async fn serves_several_requests_on_one_keep_alive_connection() {
            let mut origin = Origin::start(OK_RESPONSE).await;
            let proxy = TestProxy::start().await;
            let mut client = proxy.connect().await;

            for path in ["/users", "/users/42"] {
                let request = format!(
                    "GET http://127.0.0.1:{port}{path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n",
                    port = origin.port()
                );
                client
                    .write_all(request.as_bytes())
                    .await
                    .expect("write request");

                let response = read_response(&mut client).await;

                assert_eq!(response.status(), StatusCode::OK, "{path}");
                let forwarded = origin.next_request().await;
                assert!(
                    forwarded.starts_with(format!("GET {path} ").as_bytes()),
                    "{path}"
                );
            }
        }

        #[tokio::test]
        async fn publishes_each_completed_exchange() {
            let origin = Origin::start(OK_RESPONSE).await;
            let proxy = TestProxy::start().await;
            let mut forwards = proxy
                .state
                .event_bus
                .subscribe(Some(EventCategory::Forward));

            proxy.send(&get_from(&origin, "/users")).await;

            let Event::Forward(forward) = forwards.recv().await.expect("receive forward event")
            else {
                panic!("expected a forward event");
            };
            assert_eq!(forward.method, "GET");
            assert_eq!(forward.status, 200);
        }

        #[tokio::test]
        async fn answers_a_malformed_request_with_bad_request() {
            let proxy = TestProxy::start().await;

            let response = proxy
                .send("GET / HTTP/1.1\r\nHost example.com\r\n\r\n")
                .await;

            assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        }

        #[tokio::test]
        async fn answers_an_unreachable_upstream_with_bad_gateway() {
            let closed_port = {
                let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
                listener.local_addr().expect("address").port()
            };
            let proxy = TestProxy::start().await;

            let response = proxy
                .send(&get(
                    &format!("http://127.0.0.1:{closed_port}/"),
                    &format!("127.0.0.1:{closed_port}"),
                ))
                .await;

            assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
        }

        #[tokio::test]
        async fn answers_an_upstream_that_misses_the_timeout_with_gateway_timeout() {
            let silent = TcpListener::bind("127.0.0.1:0").await.expect("bind origin");
            let port = silent.local_addr().expect("origin address").port();
            let held = tokio::spawn(async move { silent.accept().await });
            let state = AppState::new();
            // A zero timeout expires as soon as the silent upstream fails to answer, so the
            // test does not wait on the wall clock.
            state.settings.write().await.upstream_timeout_seconds = 0;
            let proxy = TestProxy::start_with(state).await;

            let response = proxy
                .send(&get(
                    &format!("http://127.0.0.1:{port}/"),
                    &format!("127.0.0.1:{port}"),
                ))
                .await;

            assert_eq!(response.status(), StatusCode::GATEWAY_TIMEOUT);
            held.abort();
        }

        #[tokio::test]
        async fn applies_match_and_replace_rules_to_forwarded_requests() {
            let mut origin = Origin::start(OK_RESPONSE).await;
            let state = AppState::new();
            state.settings.write().await.match_replace_rules = vec![MatchReplaceRule {
                id: "spoof-agent".into(),
                enabled: true,
                location: String::new(),
                rule_type: "requestHeader".into(),
                match_str: "curl/8.5.0".into(),
                replace: "Mozilla/5.0".into(),
                is_regex: false,
            }];
            let proxy = TestProxy::start_with(state).await;
            let request = format!(
                "GET http://127.0.0.1:{port}/ HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nUser-Agent: curl/8.5.0\r\nConnection: close\r\n\r\n",
                port = origin.port()
            );

            proxy.send(&request).await;

            let forwarded = origin.next_request().await;
            assert_eq!(
                header_line(&forwarded, "user-agent").as_deref(),
                Some("Mozilla/5.0")
            );
        }

        #[tokio::test]
        async fn returns_a_framed_response_without_waiting_for_the_upstream_to_close() {
            let origin = TcpListener::bind("127.0.0.1:0").await.expect("bind origin");
            let port = origin.local_addr().expect("origin address").port();
            let (release, released) = tokio::sync::oneshot::channel::<()>();
            tokio::spawn(async move {
                let (mut stream, _) = origin.accept().await.expect("accept");
                read_raw_request(&mut stream).await;
                stream.write_all(OK_RESPONSE).await.expect("write response");
                let _ = released.await;
            });
            let proxy = TestProxy::start().await;

            let response = proxy
                .send(&get(
                    &format!("http://127.0.0.1:{port}/"),
                    &format!("127.0.0.1:{port}"),
                ))
                .await;

            assert_eq!(response.status(), StatusCode::OK);
            let _ = release.send(());
        }

        #[tokio::test]
        async fn reads_an_unframed_response_until_the_upstream_closes() {
            let origin =
                Origin::start(b"HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\n\r\nlegacy body")
                    .await;
            let proxy = TestProxy::start().await;

            let response = proxy.send(&get_from(&origin, "/")).await;

            assert_eq!(response.body(), b"legacy body");
        }

        #[tokio::test]
        async fn skips_interim_responses_before_the_final_one() {
            let origin = Origin::start(
                b"HTTP/1.1 100 Continue\r\n\r\nHTTP/1.1 201 Created\r\nContent-Length: 0\r\n\r\n",
            )
            .await;
            let proxy = TestProxy::start().await;

            let response = proxy.send(&get_from(&origin, "/users")).await;

            assert_eq!(response.status(), StatusCode::CREATED);
        }

        #[tokio::test]
        async fn answers_a_request_addressed_to_itself_with_loop_detected() {
            let proxy = TestProxy::start().await;
            let port = proxy.address.port();

            let response = proxy
                .send(&get(
                    &format!("http://localhost:{port}/"),
                    &format!("localhost:{port}"),
                ))
                .await;

            assert_eq!(response.status(), StatusCode::LOOP_DETECTED);
        }

        #[tokio::test]
        async fn refuses_a_connection_it_opened_itself() {
            let origin = Origin::start(OK_RESPONSE).await;
            let proxy = TestProxy::start().await;
            let mut client = proxy.connect().await;
            let _registration = OutboundRegistration::register(&client);

            client
                .write_all(get_from(&origin, "/").as_bytes())
                .await
                .expect("write request");
            let response = read_response(&mut client).await;

            assert_eq!(response.status(), StatusCode::LOOP_DETECTED);
        }

        #[tokio::test]
        async fn closes_open_client_connections_when_stopped() {
            let proxy = TestProxy::start().await;
            let mut events = proxy.state.event_bus.subscribe(Some(EventCategory::Proxy));
            let mut idle_client = proxy.connect().await;
            while !matches!(
                events.recv().await.expect("receive proxy event"),
                Event::Proxy(ProxyEvent::ConnectionCount { count: 1 })
            ) {}

            proxy.cancellation.cancel();

            let mut remaining = Vec::new();
            let read = idle_client
                .read_to_end(&mut remaining)
                .await
                .expect("read until closed");
            assert_eq!(read, 0);
        }
    }

    mod interception {
        use super::*;
        use crate::event_bus::InterceptionEvent;

        async fn next_held_id(events: &mut crate::event_bus::EventReceiver) -> String {
            loop {
                match events.recv().await.expect("receive interception event") {
                    Event::Interception(
                        InterceptionEvent::Request { id, .. }
                        | InterceptionEvent::Response { id, .. },
                    ) => return id,
                    _ => continue,
                }
            }
        }

        #[tokio::test]
        async fn forwards_an_intercepted_request_as_edited() {
            let mut origin = Origin::start(OK_RESPONSE).await;
            let proxy = TestProxy::start().await;
            proxy.enable_interception("allRequests").await;
            let mut events = proxy
                .state
                .event_bus
                .subscribe(Some(EventCategory::Interception));
            let mut client = proxy.connect().await;
            client
                .write_all(get_from(&origin, "/users").as_bytes())
                .await
                .expect("write request");
            let id = next_held_id(&mut events).await;
            let edited = format!(
                "GET /admin HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nConnection: close\r\n\r\n",
                origin.port()
            );

            proxy
                .state
                .interceptions
                .resolve(&id, InterceptionResolution::Modify(edited.into_bytes()))
                .await;

            let forwarded = origin.next_request().await;
            assert!(forwarded.starts_with(b"GET /admin HTTP/1.1\r\n"));
        }

        #[tokio::test]
        async fn closes_the_connection_without_forwarding_a_dropped_request() {
            let mut origin = Origin::start(OK_RESPONSE).await;
            let proxy = TestProxy::start().await;
            proxy.enable_interception("allRequests").await;
            let mut events = proxy
                .state
                .event_bus
                .subscribe(Some(EventCategory::Interception));
            let mut client = proxy.connect().await;
            client
                .write_all(get_from(&origin, "/users").as_bytes())
                .await
                .expect("write request");
            let id = next_held_id(&mut events).await;

            proxy
                .state
                .interceptions
                .resolve(&id, InterceptionResolution::Drop)
                .await;

            let mut received = Vec::new();
            client
                .read_to_end(&mut received)
                .await
                .expect("read until closed");
            assert!(received.is_empty());
            assert!(origin.requests.try_recv().is_err());
        }

        #[tokio::test]
        async fn returns_an_intercepted_response_as_edited() {
            let origin = Origin::start(OK_RESPONSE).await;
            let proxy = TestProxy::start().await;
            proxy.enable_interception("allResponses").await;
            let mut events = proxy
                .state
                .event_bus
                .subscribe(Some(EventCategory::Interception));
            let mut client = proxy.connect().await;
            client
                .write_all(get_from(&origin, "/users").as_bytes())
                .await
                .expect("write request");
            let id = next_held_id(&mut events).await;
            let edited = b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\n\r\n".to_vec();

            proxy
                .state
                .interceptions
                .resolve(&id, InterceptionResolution::Modify(edited))
                .await;

            let response = read_response(&mut client).await;
            assert_eq!(response.status(), StatusCode::FORBIDDEN);
        }
    }

    mod connect_tunnel {
        use super::*;

        async fn tls_through(
            proxy: &TestProxy,
            tunnel: TcpStream,
            server_name: &str,
        ) -> tokio_rustls::client::TlsStream<TcpStream> {
            TlsConnector::from(client_trusting(&proxy.authority))
                .connect(
                    ServerName::try_from(server_name.to_owned()).expect("server name"),
                    tunnel,
                )
                .await
                .expect("TLS handshake with the proxy")
        }

        async fn proxy_trusting_origin(origin_authority: &CertificateAuthority) -> TestProxy {
            let state = AppState::new();
            *state.upstream_tls_config.write().await = client_trusting(origin_authority);
            TestProxy::start_with(state).await
        }

        fn https_get(port: u16, path: &str) -> String {
            format!("GET {path} HTTP/1.1\r\nHost: localhost:{port}\r\nConnection: close\r\n\r\n")
        }

        #[tokio::test]
        async fn decrypts_https_traffic_using_a_certificate_from_its_authority() {
            let (_origin_certificates, origin_authority) = new_authority();
            let mut origin = Origin::start_tls(OK_RESPONSE, origin_authority.clone()).await;
            let proxy = proxy_trusting_origin(&origin_authority).await;
            let tunnel = proxy.open_tunnel("localhost", origin.port()).await;
            let mut client = tls_through(&proxy, tunnel, "localhost").await;

            client
                .write_all(https_get(origin.port(), "/users").as_bytes())
                .await
                .expect("write request");
            let response = read_response(&mut client).await;

            assert_eq!(response.status(), StatusCode::OK);
            assert!(origin
                .next_request()
                .await
                .starts_with(b"GET /users HTTP/1.1\r\n"));
        }

        #[tokio::test]
        async fn reports_an_upstream_certificate_it_cannot_verify_as_bad_gateway() {
            let (_origin_certificates, origin_authority) = new_authority();
            let (_unrelated_certificates, unrelated_authority) = new_authority();
            let origin = Origin::start_tls(OK_RESPONSE, origin_authority).await;
            let proxy = proxy_trusting_origin(&unrelated_authority).await;
            let tunnel = proxy.open_tunnel("localhost", origin.port()).await;
            let mut client = tls_through(&proxy, tunnel, "localhost").await;

            client
                .write_all(https_get(origin.port(), "/users").as_bytes())
                .await
                .expect("write request");
            let response = read_response(&mut client).await;

            assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
            assert!(String::from_utf8_lossy(response.body()).contains("certificate"));
        }

        #[tokio::test]
        async fn serves_plain_http_sent_in_the_same_packet_as_connect() {
            let mut origin = Origin::start(OK_RESPONSE).await;
            let proxy = TestProxy::start().await;
            let mut client = proxy.connect().await;
            let port = origin.port();
            let pipelined = format!(
                "CONNECT 127.0.0.1:{port} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\nGET /users HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"
            );

            client
                .write_all(pipelined.as_bytes())
                .await
                .expect("write requests");
            let acknowledgement = read_response(&mut client).await;
            let response = read_response(&mut client).await;

            assert_eq!(acknowledgement.status(), StatusCode::OK);
            assert_eq!(response.status(), StatusCode::OK);
            assert!(origin
                .next_request()
                .await
                .starts_with(b"GET /users HTTP/1.1\r\n"));
        }

        #[tokio::test]
        async fn answers_with_bad_gateway_when_tls_interception_is_unavailable() {
            let blocked = tempfile::tempdir().expect("create directory");
            let not_a_directory = blocked.path().join("certs");
            std::fs::write(&not_a_directory, b"").expect("create blocking file");
            let state = AppState::new();
            state.settings.write().await.certificate_directory =
                not_a_directory.to_string_lossy().into_owned();
            let (address, cancellation) = run_engine(&state).await;
            let mut client = TcpStream::connect(address).await.expect("connect to proxy");

            client
                .write_all(
                    b"CONNECT api.example.com:443 HTTP/1.1\r\nHost: api.example.com:443\r\n\r\n",
                )
                .await
                .expect("write CONNECT");
            let response = read_response(&mut client).await;

            assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
            cancellation.cancel();
        }

        #[tokio::test]
        async fn serves_http2_clients_that_negotiate_h2() {
            let (_origin_certificates, origin_authority) = new_authority();
            let origin = Origin::start_tls(OK_RESPONSE, origin_authority.clone()).await;
            let proxy = proxy_trusting_origin(&origin_authority).await;
            let tunnel = proxy.open_tunnel("localhost", origin.port()).await;
            let mut h2_client = (*client_trusting(&proxy.authority)).clone();
            h2_client.alpn_protocols = vec![b"h2".to_vec()];
            let tls = TlsConnector::from(Arc::new(h2_client))
                .connect(
                    ServerName::try_from("localhost").expect("server name"),
                    tunnel,
                )
                .await
                .expect("TLS handshake with the proxy");
            let (mut sender, connection) = h2::client::handshake(tls).await.expect("h2 handshake");
            tokio::spawn(connection);
            let request = Request::get(format!("https://localhost:{}/users", origin.port()))
                .body(())
                .expect("build request");

            let (response, _) = sender.send_request(request, true).expect("send request");
            let response = response.await.expect("receive response");
            let body = collect_http2_body(response.into_body())
                .await
                .expect("read body");

            assert_eq!(body, b"{\"users\":[42]}\n");
        }
    }

    mod websocket {
        use super::*;

        const SWITCHING: &[u8] = b"HTTP/1.1 101 Switching Protocols\r\nConnection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Accept: s3pPLMBiTxaQ9kYGzzhZRbK+xOo=\r\n\r\n";
        // A masked client text frame and an unmasked server text frame, as RFC 6455 requires.
        const CLIENT_FRAME: &[u8] = &[0x81, 0x84, 0x01, 0x02, 0x03, 0x04, 0x71, 0x6b, 0x6d, 0x63];
        const SERVER_FRAME: &[u8] = &[0x81, 0x04, b'p', b'o', b'n', b'g'];

        #[tokio::test]
        async fn relays_frames_in_both_directions_after_the_upgrade() {
            let origin = TcpListener::bind("127.0.0.1:0").await.expect("bind origin");
            let port = origin.local_addr().expect("origin address").port();
            let origin_task = tokio::spawn(async move {
                let (mut stream, _) = origin.accept().await.expect("accept");
                read_raw_request(&mut stream).await;
                stream.write_all(SWITCHING).await.expect("write upgrade");
                let mut frame = vec![0_u8; CLIENT_FRAME.len()];
                stream
                    .read_exact(&mut frame)
                    .await
                    .expect("read client frame");
                stream
                    .write_all(SERVER_FRAME)
                    .await
                    .expect("write server frame");
                frame
            });
            let proxy = TestProxy::start().await;
            let mut client = proxy.connect().await;
            let upgrade = format!(
                "GET http://127.0.0.1:{port}/socket HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\r\n"
            );
            client
                .write_all(upgrade.as_bytes())
                .await
                .expect("write upgrade");
            let switched = read_response(&mut client).await;
            assert_eq!(switched.status(), StatusCode::SWITCHING_PROTOCOLS);

            client
                .write_all(CLIENT_FRAME)
                .await
                .expect("write client frame");
            let mut server_frame = vec![0_u8; SERVER_FRAME.len()];
            client
                .read_exact(&mut server_frame)
                .await
                .expect("read server frame");

            assert_eq!(server_frame, SERVER_FRAME);
            assert_eq!(origin_task.await.expect("join origin"), CLIENT_FRAME);
        }
    }
}
