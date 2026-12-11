use base64::{engine::general_purpose::STANDARD, Engine as _};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
};

use crate::{
    error::{Result, WitnessError},
    state::UpstreamProxyConfig,
};

pub async fn connect(
    proxy: Option<&UpstreamProxyConfig>,
    host: &str,
    port: u16,
) -> Result<TcpStream> {
    connect_with_context(proxy, host, port, None).await
}

pub async fn connect_with_context(
    proxy: Option<&UpstreamProxyConfig>,
    host: &str,
    port: u16,
    exchange_id: Option<&str>,
) -> Result<TcpStream> {
    let exchange_id = exchange_id.unwrap_or("untracked");
    tracing::debug!(
        target: "witness_lib::network::upstream",
        phase = "connect_started",
        exchange_id,
        host,
        port,
        route = if proxy.is_some() { "proxy" } else { "direct" },
        "upstream transport connect started"
    );
    let Some(proxy) = proxy else {
        let result = TcpStream::connect((host, port))
            .await
            .map_err(WitnessError::from);
        match &result {
            Ok(stream) => tracing::info!(
                target: "witness_lib::network::upstream",
                phase = "tcp_connected",
                exchange_id,
                host,
                port,
                peer = ?stream.peer_addr().ok(),
                route = "direct",
                "direct upstream TCP connection established"
            ),
            Err(error) => tracing::warn!(
                target: "witness_lib::network::upstream",
                phase = "tcp_connect_failed",
                exchange_id,
                host,
                port,
                route = "direct",
                error = %error,
                "direct upstream TCP connection failed"
            ),
        }
        return result;
    };
    let proxy_kind = if proxy.kind == "socks5" {
        "socks5"
    } else {
        "http"
    };
    tracing::debug!(
        target: "witness_lib::network::upstream",
        phase = "proxy_route_selected",
        exchange_id,
        proxy_kind,
        proxy_host = %proxy.host,
        proxy_port = proxy.port,
        authentication_configured = !proxy.username.is_empty() || !proxy.password.is_empty(),
        "configured upstream proxy route selected"
    );
    let result = match proxy_kind {
        "socks5" => connect_via_socks5(proxy, host, port, exchange_id).await,
        _ => connect_via_http(proxy, host, port, exchange_id).await,
    };
    match &result {
        Ok(stream) => tracing::info!(
            target: "witness_lib::network::upstream",
            phase = "proxy_tunnel_ready",
            exchange_id,
            host,
            port,
            proxy_kind,
            peer = ?stream.peer_addr().ok(),
            "upstream proxy tunnel ready"
        ),
        Err(error) => tracing::warn!(
            target: "witness_lib::network::upstream",
            phase = "proxy_tunnel_failed",
            exchange_id,
            host,
            port,
            proxy_kind,
            error = %error,
            "upstream proxy tunnel failed"
        ),
    }
    result
}

async fn connect_via_http(
    proxy: &UpstreamProxyConfig,
    host: &str,
    port: u16,
    exchange_id: &str,
) -> Result<TcpStream> {
    if host.contains('\r') || host.contains('\n') {
        return Err(WitnessError::Proxy(
            "destination host contains an invalid CR or LF character".into(),
        ));
    }
    tracing::debug!(
        target: "witness_lib::network::upstream",
        phase = "http_proxy_connect_started",
        exchange_id,
        proxy_host = %proxy.host,
        proxy_port = proxy.port,
        destination_host = host,
        destination_port = port,
        "HTTP upstream proxy CONNECT started"
    );
    let mut stream = TcpStream::connect((proxy.host.as_str(), proxy.port))
        .await
        .map_err(WitnessError::from)?;
    let mut request = format!("CONNECT {host}:{port} HTTP/1.1\r\nHost: {host}:{port}\r\n");
    if !proxy.username.is_empty() || !proxy.password.is_empty() {
        let credentials = STANDARD.encode(format!("{}:{}", proxy.username, proxy.password));
        request.push_str(&format!("Proxy-Authorization: Basic {credentials}\r\n"));
    }
    request.push_str("Proxy-Connection: keep-alive\r\n\r\n");
    stream
        .write_all(request.as_bytes())
        .await
        .map_err(WitnessError::from)?;
    tracing::debug!(
        target: "witness_lib::network::upstream",
        phase = "proxy_connect_request_sent",
        exchange_id,
        destination_host = host,
        destination_port = port,
        request_bytes = request.len(),
        authentication_configured = !proxy.username.is_empty() || !proxy.password.is_empty(),
        "HTTP proxy CONNECT request sent"
    );

    let mut buffer = Vec::new();
    let mut chunk = [0_u8; 4096];
    loop {
        if let Some(end) = find_header_terminator(&buffer) {
            let head = String::from_utf8_lossy(&buffer[..end]);
            let status_line = head.lines().next().unwrap_or_default();
            let status = status_line
                .split_whitespace()
                .nth(1)
                .and_then(|value| value.parse::<u16>().ok())
                .unwrap_or(0);
            tracing::debug!(
                target: "witness_lib::network::upstream",
                phase = "proxy_connect_response_received",
                exchange_id,
                destination_host = host,
                destination_port = port,
                status,
                response_bytes = end,
                "HTTP proxy CONNECT response received"
            );
            if !(200..300).contains(&status) {
                return Err(WitnessError::Proxy(format!(
                    "upstream proxy refused CONNECT to {host}:{port}: {status_line}"
                )));
            }
            return Ok(stream);
        }
        if buffer.len() > 16 * 1024 {
            return Err(WitnessError::Proxy(
                "upstream proxy CONNECT response is too large".into(),
            ));
        }
        let read = stream.read(&mut chunk).await.map_err(WitnessError::from)?;
        if read == 0 {
            return Err(WitnessError::Proxy(
                "upstream proxy closed the connection during CONNECT".into(),
            ));
        }
        buffer.extend_from_slice(&chunk[..read]);
    }
}

fn find_header_terminator(buffer: &[u8]) -> Option<usize> {
    buffer
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .map(|index| index + 4)
}

async fn connect_via_socks5(
    proxy: &UpstreamProxyConfig,
    host: &str,
    port: u16,
    exchange_id: &str,
) -> Result<TcpStream> {
    tracing::debug!(
        target: "witness_lib::network::upstream",
        phase = "socks5_connect_started",
        exchange_id,
        proxy_host = %proxy.host,
        proxy_port = proxy.port,
        destination_host = host,
        destination_port = port,
        authentication_configured = !proxy.username.is_empty() || !proxy.password.is_empty(),
        "SOCKS5 upstream connection started"
    );
    let mut stream = TcpStream::connect((proxy.host.as_str(), proxy.port))
        .await
        .map_err(WitnessError::from)?;

    let use_auth = !proxy.username.is_empty() || !proxy.password.is_empty();
    let methods: &[u8] = if use_auth { &[0x00, 0x02] } else { &[0x00] };
    let mut greeting = vec![0x05_u8, methods.len() as u8];
    greeting.extend_from_slice(methods);
    stream
        .write_all(&greeting)
        .await
        .map_err(WitnessError::from)?;

    let mut selected = [0_u8; 2];
    stream
        .read_exact(&mut selected)
        .await
        .map_err(WitnessError::from)?;
    tracing::debug!(
        target: "witness_lib::network::upstream",
        phase = "socks5_method_selected",
        exchange_id,
        method = selected[1],
        "SOCKS5 authentication method selected"
    );
    if selected[0] != 0x05 {
        return Err(WitnessError::Proxy(
            "upstream SOCKS5 proxy returned an unexpected version".into(),
        ));
    }
    match selected[1] {
        0x00 => {}
        0x02 => authenticate_socks5(&mut stream, proxy, exchange_id).await?,
        0xFF => {
            return Err(WitnessError::Proxy(
                "upstream SOCKS5 proxy rejected all authentication methods".into(),
            ))
        }
        other => {
            return Err(WitnessError::Proxy(format!(
                "upstream SOCKS5 proxy selected an unsupported authentication method: {other}"
            )))
        }
    }

    let mut request = vec![0x05_u8, 0x01, 0x00, 0x03];
    let host_bytes = host.as_bytes();
    if host_bytes.len() > 255 {
        return Err(WitnessError::Proxy(
            "destination host name is too long for a SOCKS5 request".into(),
        ));
    }
    request.push(host_bytes.len() as u8);
    request.extend_from_slice(host_bytes);
    request.extend_from_slice(&port.to_be_bytes());
    stream
        .write_all(&request)
        .await
        .map_err(WitnessError::from)?;
    tracing::debug!(
        target: "witness_lib::network::upstream",
        phase = "socks5_request_sent",
        exchange_id,
        destination_host = host,
        destination_port = port,
        request_bytes = request.len(),
        "SOCKS5 destination request sent"
    );

    let mut reply_head = [0_u8; 4];
    stream
        .read_exact(&mut reply_head)
        .await
        .map_err(WitnessError::from)?;
    tracing::debug!(
        target: "witness_lib::network::upstream",
        phase = "socks5_reply_received",
        exchange_id,
        reply_code = reply_head[1],
        address_type = reply_head[3],
        "SOCKS5 destination reply received"
    );
    if reply_head[0] != 0x05 {
        return Err(WitnessError::Proxy(
            "upstream SOCKS5 proxy returned an unexpected reply version".into(),
        ));
    }
    if reply_head[1] != 0x00 {
        return Err(WitnessError::Proxy(format!(
            "upstream SOCKS5 proxy refused the connection to {host}:{port} (code {})",
            reply_head[1]
        )));
    }
    match reply_head[3] {
        0x01 => skip_exact(&mut stream, 4 + 2).await?,
        0x04 => skip_exact(&mut stream, 16 + 2).await?,
        0x03 => {
            let mut length = [0_u8; 1];
            stream
                .read_exact(&mut length)
                .await
                .map_err(WitnessError::from)?;
            skip_exact(&mut stream, length[0] as usize + 2).await?;
        }
        other => {
            return Err(WitnessError::Proxy(format!(
                "upstream SOCKS5 proxy returned an unsupported address type: {other}"
            )))
        }
    }

    Ok(stream)
}

async fn authenticate_socks5(
    stream: &mut TcpStream,
    proxy: &UpstreamProxyConfig,
    exchange_id: &str,
) -> Result<()> {
    if proxy.username.len() > 255 || proxy.password.len() > 255 {
        return Err(WitnessError::Proxy(
            "upstream SOCKS5 username and password must each be 255 bytes or fewer".into(),
        ));
    }
    let mut request = vec![0x01_u8, proxy.username.len() as u8];
    request.extend_from_slice(proxy.username.as_bytes());
    request.push(proxy.password.len() as u8);
    request.extend_from_slice(proxy.password.as_bytes());
    stream
        .write_all(&request)
        .await
        .map_err(WitnessError::from)?;
    tracing::debug!(
        target: "witness_lib::network::upstream",
        phase = "socks5_authentication_sent",
        exchange_id,
        username_bytes = proxy.username.len(),
        password_configured = !proxy.password.is_empty(),
        "SOCKS5 username/password authentication sent"
    );

    let mut response = [0_u8; 2];
    stream
        .read_exact(&mut response)
        .await
        .map_err(WitnessError::from)?;
    tracing::debug!(
        target: "witness_lib::network::upstream",
        phase = "socks5_authentication_response",
        exchange_id,
        status = response[1],
        "SOCKS5 authentication response received"
    );
    if response[1] != 0x00 {
        return Err(WitnessError::Proxy(
            "upstream SOCKS5 proxy rejected the supplied credentials".into(),
        ));
    }
    Ok(())
}

async fn skip_exact(stream: &mut TcpStream, length: usize) -> Result<()> {
    let mut buffer = vec![0_u8; length];
    stream
        .read_exact(&mut buffer)
        .await
        .map_err(WitnessError::from)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::net::{Ipv4Addr, Ipv6Addr};

    use tokio::{net::TcpListener, task::JoinHandle};

    use super::*;

    const DESTINATION: &str = "api.example.com";

    async fn listen() -> TcpListener {
        TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind fake proxy")
    }

    fn proxy_config(kind: &str, listener: &TcpListener) -> UpstreamProxyConfig {
        UpstreamProxyConfig {
            enabled: true,
            kind: kind.into(),
            host: "127.0.0.1".into(),
            port: listener.local_addr().expect("fake proxy address").port(),
            ..UpstreamProxyConfig::default()
        }
    }

    fn with_credentials(config: UpstreamProxyConfig) -> UpstreamProxyConfig {
        UpstreamProxyConfig {
            username: "tester".into(),
            password: "correct horse".into(),
            ..config
        }
    }

    mod direct {
        use super::*;

        #[tokio::test]
        async fn connects_straight_to_the_destination_without_a_proxy() {
            let destination = listen().await;
            let port = destination
                .local_addr()
                .expect("destination address")
                .port();

            let stream = connect(None, "127.0.0.1", port).await.expect("connect");

            let (_, client) = destination.accept().await.expect("accept connection");
            assert_eq!(stream.local_addr().expect("local address"), client);
        }
    }

    mod http_proxy {
        use super::*;

        const ESTABLISHED: &[u8] = b"HTTP/1.1 200 Connection Established\r\n\r\n";

        async fn read_head(stream: &mut TcpStream) -> String {
            let mut head = Vec::new();
            let mut byte = [0_u8; 1];
            while !head.ends_with(b"\r\n\r\n") {
                if stream.read(&mut byte).await.expect("read CONNECT head") == 0 {
                    break;
                }
                head.push(byte[0]);
            }
            String::from_utf8(head).expect("UTF-8 CONNECT head")
        }

        /// Accepts one connection, answers the CONNECT head with `reply`, then returns the head
        /// and everything the client sent through the tunnel until it disconnected.
        fn serve_connect(listener: TcpListener, reply: Vec<u8>) -> JoinHandle<(String, Vec<u8>)> {
            tokio::spawn(async move {
                let (mut stream, _) = listener.accept().await.expect("accept proxy client");
                let head = read_head(&mut stream).await;
                stream.write_all(&reply).await.expect("write CONNECT reply");
                let mut tunnelled = Vec::new();
                let _ = stream.read_to_end(&mut tunnelled).await;
                (head, tunnelled)
            })
        }

        #[tokio::test]
        async fn requests_a_tunnel_to_the_destination_host_and_port() {
            let listener = listen().await;
            let proxy = proxy_config("http", &listener);
            let fake = serve_connect(listener, ESTABLISHED.to_vec());

            drop(
                connect(Some(&proxy), DESTINATION, 8443)
                    .await
                    .expect("connect"),
            );

            let (head, _) = fake.await.expect("join fake proxy");
            assert!(
                head.starts_with("CONNECT api.example.com:8443 HTTP/1.1\r\n"),
                "{head}"
            );
        }

        #[tokio::test]
        async fn returns_a_stream_that_carries_bytes_through_the_tunnel() {
            let listener = listen().await;
            let proxy = proxy_config("http", &listener);
            let fake = serve_connect(listener, ESTABLISHED.to_vec());
            let request = b"GET / HTTP/1.1\r\nHost: api.example.com\r\n\r\n";

            let mut stream = connect(Some(&proxy), DESTINATION, 80)
                .await
                .expect("connect");
            stream
                .write_all(request)
                .await
                .expect("write through tunnel");
            drop(stream);

            let (_, tunnelled) = fake.await.expect("join fake proxy");
            assert_eq!(tunnelled, request);
        }

        #[tokio::test]
        async fn sends_basic_proxy_authorization_when_credentials_are_configured() {
            let listener = listen().await;
            let proxy = with_credentials(proxy_config("http", &listener));
            let fake = serve_connect(listener, ESTABLISHED.to_vec());
            let expected = format!(
                "\r\nProxy-Authorization: Basic {}\r\n",
                STANDARD.encode("tester:correct horse")
            );

            drop(
                connect(Some(&proxy), DESTINATION, 443)
                    .await
                    .expect("connect"),
            );

            let (head, _) = fake.await.expect("join fake proxy");
            assert!(head.contains(&expected), "{head}");
        }

        #[tokio::test]
        async fn omits_proxy_authorization_without_credentials() {
            let listener = listen().await;
            let proxy = proxy_config("http", &listener);
            let fake = serve_connect(listener, ESTABLISHED.to_vec());

            drop(
                connect(Some(&proxy), DESTINATION, 443)
                    .await
                    .expect("connect"),
            );

            let (head, _) = fake.await.expect("join fake proxy");
            assert!(
                !head.to_ascii_lowercase().contains("proxy-authorization"),
                "{head}"
            );
        }

        #[tokio::test]
        async fn fails_when_the_proxy_refuses_the_tunnel() {
            let listener = listen().await;
            let proxy = proxy_config("http", &listener);
            let refusal =
                b"HTTP/1.1 407 Proxy Authentication Required\r\nContent-Length: 0\r\n\r\n";
            serve_connect(listener, refusal.to_vec());

            let result = connect(Some(&proxy), DESTINATION, 443).await;

            assert!(matches!(result, Err(WitnessError::Proxy(_))));
        }

        #[tokio::test]
        async fn fails_when_the_proxy_closes_before_finishing_its_reply() {
            let listener = listen().await;
            let proxy = proxy_config("http", &listener);
            tokio::spawn(async move {
                let (mut stream, _) = listener.accept().await.expect("accept proxy client");
                read_head(&mut stream).await;
                stream
                    .write_all(b"HTTP/1.1 200 Connection Established\r\n")
                    .await
                    .expect("write partial reply");
            });

            let result = connect(Some(&proxy), DESTINATION, 443).await;

            assert!(matches!(result, Err(WitnessError::Proxy(_))));
        }

        #[tokio::test]
        async fn fails_when_the_reply_head_exceeds_16_kib() {
            let listener = listen().await;
            let proxy = proxy_config("http", &listener);
            let unterminated_head =
                format!("HTTP/1.1 200 OK\r\nX-Padding: {}", "a".repeat(16 * 1024));
            serve_connect(listener, unterminated_head.into_bytes());

            let result = connect(Some(&proxy), DESTINATION, 443).await;

            assert!(matches!(result, Err(WitnessError::Proxy(_))));
        }

        #[tokio::test]
        async fn rejects_a_destination_host_containing_a_line_break_before_connecting() {
            let proxy_listener =
                std::net::TcpListener::bind("127.0.0.1:0").expect("bind fake proxy");
            proxy_listener
                .set_nonblocking(true)
                .expect("make fake proxy non-blocking");
            let proxy = UpstreamProxyConfig {
                enabled: true,
                host: "127.0.0.1".into(),
                port: proxy_listener
                    .local_addr()
                    .expect("fake proxy address")
                    .port(),
                ..UpstreamProxyConfig::default()
            };
            let injected_host = "api.example.com\r\nX-Injected: true";

            let result = connect(Some(&proxy), injected_host, 443).await;

            assert!(matches!(result, Err(WitnessError::Proxy(_))));
            let pending_connection = proxy_listener.accept();
            assert!(matches!(
                pending_connection,
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock
            ));
        }
    }

    mod socks5_proxy {
        use super::*;

        const NO_AUTHENTICATION: u8 = 0x00;
        const USERNAME_PASSWORD: u8 = 0x02;
        const NO_ACCEPTABLE_METHODS: u8 = 0xff;
        const SUCCEEDED: u8 = 0x00;
        const CONNECTION_REFUSED: u8 = 0x05;
        const BOUND_PORT: u16 = 1080;

        fn bound_address(address_type: u8, address: &[u8]) -> Vec<u8> {
            let mut bytes = vec![address_type];
            bytes.extend_from_slice(address);
            bytes.extend_from_slice(&BOUND_PORT.to_be_bytes());
            bytes
        }

        fn ipv4_bound_address() -> Vec<u8> {
            bound_address(0x01, &Ipv4Addr::new(192, 0, 2, 1).octets())
        }

        fn ipv6_bound_address() -> Vec<u8> {
            let address: Ipv6Addr = "2001:db8::1".parse().expect("documentation address");
            bound_address(0x04, &address.octets())
        }

        fn domain_bound_address() -> Vec<u8> {
            let name = b"proxy.example.com";
            bound_address(0x03, &[&[name.len() as u8], &name[..]].concat())
        }

        /// The fake proxy's answer at each step of the handshake.
        #[derive(Clone)]
        struct Script {
            method: u8,
            auth_status: u8,
            reply_code: u8,
            bound_address: Vec<u8>,
            first_tunnel_bytes: Vec<u8>,
        }

        impl Default for Script {
            fn default() -> Self {
                Self {
                    method: NO_AUTHENTICATION,
                    auth_status: SUCCEEDED,
                    reply_code: SUCCEEDED,
                    bound_address: ipv4_bound_address(),
                    first_tunnel_bytes: Vec::new(),
                }
            }
        }

        /// What the fake proxy received from the client.
        #[derive(Debug, Default)]
        struct Observed {
            offered_methods: Vec<u8>,
            credentials: Option<(String, String)>,
            destination: Option<(String, u16)>,
        }

        async fn read_length_prefixed(stream: &mut TcpStream) -> Option<Vec<u8>> {
            let length = stream.read_u8().await.ok()?;
            let mut field = vec![0_u8; length as usize];
            stream.read_exact(&mut field).await.ok()?;
            Some(field)
        }

        async fn run_socks5(
            stream: &mut TcpStream,
            script: &Script,
            observed: &mut Observed,
        ) -> Option<()> {
            let _version = stream.read_u8().await.ok()?;
            observed.offered_methods = read_length_prefixed(stream).await?;
            stream.write_all(&[0x05, script.method]).await.ok()?;
            match script.method {
                NO_AUTHENTICATION => {}
                USERNAME_PASSWORD => {
                    let _auth_version = stream.read_u8().await.ok()?;
                    let username = read_length_prefixed(stream).await?;
                    let password = read_length_prefixed(stream).await?;
                    observed.credentials = Some((
                        String::from_utf8(username).ok()?,
                        String::from_utf8(password).ok()?,
                    ));
                    stream.write_all(&[0x01, script.auth_status]).await.ok()?;
                }
                _ => return None,
            }
            let mut request_head = [0_u8; 4];
            stream.read_exact(&mut request_head).await.ok()?;
            let host = read_length_prefixed(stream).await?;
            let port = stream.read_u16().await.ok()?;
            observed.destination = Some((String::from_utf8(host).ok()?, port));
            let mut reply = vec![0x05, script.reply_code, 0x00];
            reply.extend_from_slice(&script.bound_address);
            reply.extend_from_slice(&script.first_tunnel_bytes);
            stream.write_all(&reply).await.ok()?;
            let _ = stream.read_to_end(&mut Vec::new()).await;
            Some(())
        }

        fn serve_socks5(listener: TcpListener, script: Script) -> JoinHandle<Observed> {
            tokio::spawn(async move {
                let (mut stream, _) = listener.accept().await.expect("accept proxy client");
                let mut observed = Observed::default();
                run_socks5(&mut stream, &script, &mut observed).await;
                observed
            })
        }

        #[tokio::test]
        async fn requests_the_destination_by_host_name() {
            let listener = listen().await;
            let proxy = proxy_config("socks5", &listener);
            let fake = serve_socks5(listener, Script::default());

            drop(
                connect(Some(&proxy), DESTINATION, 443)
                    .await
                    .expect("connect"),
            );

            let observed = fake.await.expect("join fake proxy");
            assert_eq!(observed.destination, Some((DESTINATION.to_owned(), 443)));
        }

        #[tokio::test]
        async fn offers_only_no_authentication_without_credentials() {
            let listener = listen().await;
            let proxy = proxy_config("socks5", &listener);
            let fake = serve_socks5(listener, Script::default());

            drop(
                connect(Some(&proxy), DESTINATION, 443)
                    .await
                    .expect("connect"),
            );

            let observed = fake.await.expect("join fake proxy");
            assert_eq!(observed.offered_methods, vec![NO_AUTHENTICATION]);
        }

        #[tokio::test]
        async fn sends_the_configured_credentials_when_the_proxy_asks_for_them() {
            let listener = listen().await;
            let proxy = with_credentials(proxy_config("socks5", &listener));
            let script = Script {
                method: USERNAME_PASSWORD,
                ..Script::default()
            };
            let fake = serve_socks5(listener, script);

            drop(
                connect(Some(&proxy), DESTINATION, 443)
                    .await
                    .expect("connect"),
            );

            let observed = fake.await.expect("join fake proxy");
            assert_eq!(
                observed.credentials,
                Some(("tester".to_owned(), "correct horse".to_owned()))
            );
        }

        #[tokio::test]
        async fn fails_when_the_proxy_rejects_the_credentials() {
            let listener = listen().await;
            let proxy = with_credentials(proxy_config("socks5", &listener));
            let script = Script {
                method: USERNAME_PASSWORD,
                auth_status: 0x01,
                ..Script::default()
            };
            serve_socks5(listener, script);

            let result = connect(Some(&proxy), DESTINATION, 443).await;

            assert!(matches!(result, Err(WitnessError::Proxy(_))));
        }

        #[tokio::test]
        async fn fails_when_the_proxy_accepts_none_of_the_offered_methods() {
            let listener = listen().await;
            let proxy = proxy_config("socks5", &listener);
            let script = Script {
                method: NO_ACCEPTABLE_METHODS,
                ..Script::default()
            };
            serve_socks5(listener, script);

            let result = connect(Some(&proxy), DESTINATION, 443).await;

            assert!(matches!(result, Err(WitnessError::Proxy(_))));
        }

        #[tokio::test]
        async fn fails_when_the_proxy_refuses_the_destination() {
            let listener = listen().await;
            let proxy = proxy_config("socks5", &listener);
            let script = Script {
                reply_code: CONNECTION_REFUSED,
                ..Script::default()
            };
            serve_socks5(listener, script);

            let result = connect(Some(&proxy), DESTINATION, 443).await;

            assert!(matches!(result, Err(WitnessError::Proxy(_))));
        }

        #[tokio::test]
        async fn fails_on_an_unknown_bound_address_type() {
            let listener = listen().await;
            let proxy = proxy_config("socks5", &listener);
            let script = Script {
                bound_address: bound_address(0x09, &[]),
                ..Script::default()
            };
            serve_socks5(listener, script);

            let result = connect(Some(&proxy), DESTINATION, 443).await;

            assert!(matches!(result, Err(WitnessError::Proxy(_))));
        }

        #[tokio::test]
        async fn consumes_the_whole_bound_address_before_handing_over_the_tunnel() {
            let cases = [
                ("IPv4", ipv4_bound_address()),
                ("IPv6", ipv6_bound_address()),
                ("domain name", domain_bound_address()),
            ];
            let server_banner = b"SSH-2.0-OpenSSH_9.6\r\n";

            for (name, bound_address) in cases {
                let listener = listen().await;
                let proxy = proxy_config("socks5", &listener);
                let script = Script {
                    bound_address,
                    first_tunnel_bytes: server_banner.to_vec(),
                    ..Script::default()
                };
                serve_socks5(listener, script);

                let mut stream = connect(Some(&proxy), DESTINATION, 22).await.expect(name);
                let mut received = vec![0_u8; server_banner.len()];
                stream.read_exact(&mut received).await.expect(name);

                assert_eq!(received, server_banner, "{name}");
            }
        }

        #[tokio::test]
        async fn rejects_a_destination_host_longer_than_255_bytes() {
            let listener = listen().await;
            let proxy = proxy_config("socks5", &listener);
            let fake = serve_socks5(listener, Script::default());
            let long_host = format!("{}.example.com", "a".repeat(256 - ".example.com".len()));

            let result = connect(Some(&proxy), &long_host, 443).await;

            assert!(matches!(result, Err(WitnessError::Proxy(_))));
            assert_eq!(fake.await.expect("join fake proxy").destination, None);
        }

        #[tokio::test]
        async fn rejects_credentials_longer_than_255_bytes() {
            let listener = listen().await;
            let proxy = UpstreamProxyConfig {
                username: "a".repeat(256),
                ..with_credentials(proxy_config("socks5", &listener))
            };
            let script = Script {
                method: USERNAME_PASSWORD,
                ..Script::default()
            };
            let fake = serve_socks5(listener, script);

            let result = connect(Some(&proxy), DESTINATION, 443).await;

            assert!(matches!(result, Err(WitnessError::Proxy(_))));
            assert_eq!(fake.await.expect("join fake proxy").credentials, None);
        }
    }
}
