use std::{
    collections::HashMap,
    net::{Ipv4Addr, SocketAddr},
    sync::{Arc, OnceLock},
    time::Duration,
};

use ::http::{header, Method, Request, StatusCode};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tauri::{AppHandle, Emitter};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::{oneshot, watch, Mutex},
};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::state::SettingsState;

pub const CALL_EVENT: &str = "witness-mcp-call";
pub const SUPPORTED_PROTOCOL_VERSIONS: &[&str] = &["2025-06-18", "2025-03-26", "2024-11-05"];
pub const DEFAULT_PORT: u16 = 39170;
pub const ENDPOINT_PATH: &str = "/mcp";

const CALL_TIMEOUT: Duration = Duration::from_secs(15 * 60);
const CATALOG_WAIT: Duration = Duration::from_secs(20);
const IDLE_TIMEOUT: Duration = Duration::from_secs(120);
const MAX_HEADER_BYTES: usize = 64 * 1024;
const MAX_REQUEST_BYTES: usize = 32 * 1024 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct McpToolDefinition {
    pub name: String,
    pub description: String,
    pub input_schema: Value,
    #[serde(default)]
    pub title: String,
    pub read_only: bool,
    #[serde(default)]
    pub destructive: bool,
    #[serde(default)]
    pub open_world: bool,
}

#[derive(Debug, Clone, Default)]
struct Catalog {
    tools: Vec<McpToolDefinition>,
    instructions: String,
}

#[derive(Debug, Clone, Default)]
struct Config {
    token: String,
    read_only: bool,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct McpStatus {
    pub running: bool,
    pub port: Option<u16>,
    pub url: Option<String>,
    pub read_only: bool,
    pub tool_count: usize,
    pub error: Option<String>,
    pub last_client: Option<String>,
    pub last_tool: Option<String>,
    pub last_call_at: Option<String>,
    pub call_count: u64,
}

#[derive(Debug, Default)]
struct Activity {
    error: Option<String>,
    last_client: Option<String>,
    last_tool: Option<String>,
    last_call_at: Option<String>,
    call_count: u64,
}

struct Running {
    port: u16,
    cancellation: CancellationToken,
}

type CallOutcome = std::result::Result<Value, String>;

struct Inner {
    app: OnceLock<AppHandle>,
    catalog: watch::Sender<Option<Arc<Catalog>>>,
    config: std::sync::RwLock<Config>,
    pending: std::sync::Mutex<HashMap<String, oneshot::Sender<CallOutcome>>>,
    running: Mutex<Option<Running>>,
    activity: std::sync::Mutex<Activity>,
}

#[derive(Clone)]
pub struct McpServer {
    inner: Arc<Inner>,
}

impl Default for McpServer {
    fn default() -> Self {
        Self::new()
    }
}

impl McpServer {
    pub fn new() -> Self {
        let (catalog, _) = watch::channel(None);
        Self {
            inner: Arc::new(Inner {
                app: OnceLock::new(),
                catalog,
                config: std::sync::RwLock::new(Config::default()),
                pending: std::sync::Mutex::new(HashMap::new()),
                running: Mutex::new(None),
                activity: std::sync::Mutex::new(Activity::default()),
            }),
        }
    }

    pub fn attach(&self, app: AppHandle) {
        let _ = self.inner.app.set(app);
    }

    pub fn register_catalog(&self, tools: Vec<McpToolDefinition>, instructions: String) {
        self.inner.catalog.send_replace(Some(Arc::new(Catalog {
            tools,
            instructions,
        })));
    }

    pub async fn apply(&self, settings: &SettingsState) -> std::result::Result<(), String> {
        {
            let mut config = self
                .inner
                .config
                .write()
                .map_err(|_| "MCP configuration lock poisoned".to_string())?;
            config.token = settings.mcp_token.clone();
            config.read_only = settings.mcp_read_only;
        }
        let mut running = self.inner.running.lock().await;
        if !settings.mcp_enabled {
            if let Some(previous) = running.take() {
                previous.cancellation.cancel();
                tracing::info!(module = "mcp", "Witness MCP server stopped");
            }
            self.set_error(None);
            return Ok(());
        }
        if settings.mcp_token.trim().is_empty() {
            return Err("the MCP access token is missing".into());
        }
        if running
            .as_ref()
            .is_some_and(|current| current.port == settings.mcp_port)
        {
            return Ok(());
        }
        if let Some(previous) = running.take() {
            previous.cancellation.cancel();
        }
        let address = SocketAddr::from((Ipv4Addr::LOCALHOST, settings.mcp_port));
        let listener = match TcpListener::bind(address).await {
            Ok(listener) => listener,
            Err(error) => {
                let message = format!(
                    "could not listen on 127.0.0.1:{}: {error}",
                    settings.mcp_port
                );
                self.set_error(Some(message.clone()));
                return Err(message);
            }
        };
        let cancellation = CancellationToken::new();
        let server = self.clone();
        let token = cancellation.clone();
        tauri::async_runtime::spawn(async move { server.serve(listener, token).await });
        *running = Some(Running {
            port: settings.mcp_port,
            cancellation,
        });
        self.set_error(None);
        tracing::info!(
            module = "mcp",
            port = settings.mcp_port,
            read_only = settings.mcp_read_only,
            "Witness MCP server listening on http://127.0.0.1:{}{}",
            settings.mcp_port,
            ENDPOINT_PATH
        );
        Ok(())
    }

    pub fn complete_call(&self, id: &str, outcome: CallOutcome) -> bool {
        let sender = self
            .inner
            .pending
            .lock()
            .ok()
            .and_then(|mut pending| pending.remove(id));
        sender.is_some_and(|sender| sender.send(outcome).is_ok())
    }

    pub async fn status(&self) -> McpStatus {
        let port = self.inner.running.lock().await.as_ref().map(|r| r.port);
        let read_only = self
            .inner
            .config
            .read()
            .map(|config| config.read_only)
            .unwrap_or(false);
        let tool_count = self
            .inner
            .catalog
            .borrow()
            .as_ref()
            .map(|catalog| visible_tools(catalog, read_only).count())
            .unwrap_or(0);
        let activity = self.inner.activity.lock().ok();
        let activity = activity.as_deref();
        McpStatus {
            running: port.is_some(),
            port,
            url: port.map(endpoint_url),
            read_only,
            tool_count,
            error: activity.and_then(|a| a.error.clone()),
            last_client: activity.and_then(|a| a.last_client.clone()),
            last_tool: activity.and_then(|a| a.last_tool.clone()),
            last_call_at: activity.and_then(|a| a.last_call_at.clone()),
            call_count: activity.map(|a| a.call_count).unwrap_or(0),
        }
    }

    fn set_error(&self, error: Option<String>) {
        if let Ok(mut activity) = self.inner.activity.lock() {
            activity.error = error;
        }
    }

    fn config(&self) -> Config {
        self.inner
            .config
            .read()
            .map(|config| config.clone())
            .unwrap_or_default()
    }

    async fn serve(self, listener: TcpListener, cancellation: CancellationToken) {
        let port = listener.local_addr().map(|a| a.port()).unwrap_or_default();
        loop {
            tokio::select! {
                () = cancellation.cancelled() => break,
                accepted = listener.accept() => match accepted {
                    Ok((stream, peer)) => {
                        if !peer.ip().is_loopback() {
                            continue;
                        }
                        let server = self.clone();
                        let token = cancellation.child_token();
                        tauri::async_runtime::spawn(async move {
                            tokio::select! {
                                () = token.cancelled() => {}
                                () = server.handle_connection(stream, port) => {}
                            }
                        });
                    }
                    Err(error) => {
                        tracing::warn!(module = "mcp", %error, "MCP accept failed");
                        tokio::time::sleep(Duration::from_millis(100)).await;
                    }
                },
            }
        }
    }

    async fn handle_connection(&self, mut stream: TcpStream, port: u16) {
        let mut buffer: Vec<u8> = Vec::with_capacity(8 * 1024);
        let mut chunk = vec![0_u8; 64 * 1024];
        loop {
            let parsed = loop {
                match crate::http::parse_request(&buffer) {
                    Ok(Some(parsed)) => break Some(parsed),
                    Ok(None) => {}
                    Err(error) => {
                        let response =
                            HttpReply::text(StatusCode::BAD_REQUEST, &format!("{error}"));
                        let _ = stream.write_all(&response.into_bytes(false)).await;
                        return;
                    }
                }
                let headers_incomplete = !buffer.windows(4).any(|w| w == b"\r\n\r\n");
                if (headers_incomplete && buffer.len() > MAX_HEADER_BYTES)
                    || buffer.len() > MAX_REQUEST_BYTES
                {
                    let response =
                        HttpReply::text(StatusCode::PAYLOAD_TOO_LARGE, "request too large");
                    let _ = stream.write_all(&response.into_bytes(false)).await;
                    return;
                }
                match tokio::time::timeout(IDLE_TIMEOUT, stream.read(&mut chunk)).await {
                    Ok(Ok(0)) | Ok(Err(_)) | Err(_) => break None,
                    Ok(Ok(read)) => buffer.extend_from_slice(&chunk[..read]),
                }
            };
            let Some((request, consumed)) = parsed else {
                return;
            };
            buffer.drain(..consumed);
            let keep_alive = crate::http::is_keep_alive(request.headers());
            let reply = self.handle_http(request, port).await;
            if stream
                .write_all(&reply.into_bytes(keep_alive))
                .await
                .is_err()
                || !keep_alive
            {
                return;
            }
        }
    }

    async fn handle_http(&self, request: Request<Vec<u8>>, port: u16) -> HttpReply {
        if !host_allowed(request.headers(), port) {
            return HttpReply::text(StatusCode::FORBIDDEN, "host not allowed");
        }
        if !origin_allowed(request.headers()) {
            return HttpReply::text(StatusCode::FORBIDDEN, "origin not allowed");
        }
        let path = request.uri().path();
        if path != ENDPOINT_PATH && path != "/mcp/" {
            return HttpReply::text(StatusCode::NOT_FOUND, "not found");
        }
        let config = self.config();
        if !bearer_matches(request.headers(), &config.token) {
            return HttpReply::text(StatusCode::UNAUTHORIZED, "missing or invalid bearer token")
                .with_header("WWW-Authenticate", "Bearer realm=\"witness\"");
        }
        if request.method() != Method::POST {
            return HttpReply::text(StatusCode::METHOD_NOT_ALLOWED, "use POST")
                .with_header("Allow", "POST");
        }
        let body: Value = match serde_json::from_slice(request.body()) {
            Ok(body) => body,
            Err(error) => {
                return HttpReply::json(
                    StatusCode::BAD_REQUEST,
                    &rpc_error(Value::Null, -32700, &format!("parse error: {error}")),
                )
            }
        };
        let response = match body {
            Value::Array(messages) => {
                let mut replies = Vec::new();
                for message in messages {
                    if let Some(reply) = self.handle_message(message, &config).await {
                        replies.push(reply);
                    }
                }
                (!replies.is_empty()).then_some(Value::Array(replies))
            }
            message => self.handle_message(message, &config).await,
        };
        match response {
            Some(value) => HttpReply::json(StatusCode::OK, &value),
            None => HttpReply::empty(StatusCode::ACCEPTED),
        }
    }

    async fn handle_message(&self, message: Value, config: &Config) -> Option<Value> {
        let method = message.get("method").and_then(Value::as_str)?;
        let id = message.get("id").cloned();
        let params = message.get("params").cloned().unwrap_or(Value::Null);
        let result = match method {
            "initialize" => Ok(self.initialize(&params).await),
            "ping" => Ok(json!({})),
            "tools/list" => self.list_tools(config.read_only).await,
            "tools/call" => self.call_tool(&params, config.read_only).await,
            _ if id.is_none() => return None,
            other => Err((-32601, format!("method not found: {other}"))),
        };
        let id = id?;
        Some(match result {
            Ok(result) => json!({ "jsonrpc": "2.0", "id": id, "result": result }),
            Err((code, message)) => rpc_error(id, code, &message),
        })
    }

    async fn initialize(&self, params: &Value) -> Value {
        let requested = params
            .get("protocolVersion")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let version = SUPPORTED_PROTOCOL_VERSIONS
            .iter()
            .find(|candidate| **candidate == requested)
            .copied()
            .unwrap_or(SUPPORTED_PROTOCOL_VERSIONS[0]);
        let client = params.get("clientInfo").map(|info| {
            let name = info.get("name").and_then(Value::as_str).unwrap_or("client");
            match info.get("version").and_then(Value::as_str) {
                Some(version) => format!("{name} {version}"),
                None => name.to_string(),
            }
        });
        if let Ok(mut activity) = self.inner.activity.lock() {
            activity.last_client = client.clone();
        }
        tracing::info!(
            module = "mcp",
            client = client.as_deref().unwrap_or("unknown"),
            protocol = version,
            "MCP client connected"
        );
        let instructions = self
            .wait_for_catalog()
            .await
            .map(|catalog| catalog.instructions.clone())
            .unwrap_or_default();
        let mut result = json!({
            "protocolVersion": version,
            "capabilities": { "tools": { "listChanged": false } },
            "serverInfo": {
                "name": "witness",
                "title": "Witness",
                "version": env!("CARGO_PKG_VERSION"),
            },
        });
        if !instructions.is_empty() {
            result["instructions"] = Value::String(instructions);
        }
        result
    }

    async fn wait_for_catalog(&self) -> Option<Arc<Catalog>> {
        let mut receiver = self.inner.catalog.subscribe();
        let ready = tokio::time::timeout(CATALOG_WAIT, receiver.wait_for(Option::is_some)).await;
        match ready {
            Ok(Ok(catalog)) => catalog.clone(),
            _ => None,
        }
    }

    async fn list_tools(&self, read_only: bool) -> std::result::Result<Value, (i64, String)> {
        let catalog = self.wait_for_catalog().await.ok_or_else(not_ready)?;
        let tools: Vec<Value> = visible_tools(&catalog, read_only).map(tool_json).collect();
        Ok(json!({ "tools": tools }))
    }

    async fn call_tool(
        &self,
        params: &Value,
        read_only: bool,
    ) -> std::result::Result<Value, (i64, String)> {
        let catalog = self.wait_for_catalog().await.ok_or_else(not_ready)?;
        let name = params
            .get("name")
            .and_then(Value::as_str)
            .ok_or_else(|| (-32602, "tools/call needs a tool name".to_string()))?;
        let Some(tool) = catalog.tools.iter().find(|tool| tool.name == name) else {
            return Err((-32602, format!("unknown tool: {name}")));
        };
        if read_only && !tool.read_only {
            return Ok(tool_result(
                &format!(
                    "{name} changes Witness state, and the Witness MCP server is in read-only \
                     mode. Turn off read-only mode in Settings → AI Inference to use it."
                ),
                true,
            ));
        }
        let arguments = match params.get("arguments") {
            None | Some(Value::Null) => json!({}),
            Some(value @ Value::Object(_)) => value.clone(),
            Some(_) => return Err((-32602, "tool arguments must be an object".into())),
        };
        if let Ok(mut activity) = self.inner.activity.lock() {
            activity.call_count += 1;
            activity.last_tool = Some(name.to_string());
            activity.last_call_at = Some(chrono::Utc::now().to_rfc3339());
        }
        tracing::info!(module = "mcp", tool = name, "MCP tool call");
        Ok(match self.dispatch(name, arguments).await {
            Ok(value) => tool_result(&result_text(&value), false),
            Err(error) => {
                tracing::info!(module = "mcp", tool = name, %error, "MCP tool call failed");
                tool_result(&error, true)
            }
        })
    }

    async fn dispatch(&self, name: &str, arguments: Value) -> CallOutcome {
        let app = self
            .inner
            .app
            .get()
            .ok_or_else(|| "Witness is still starting".to_string())?;
        let id = Uuid::new_v4().to_string();
        let (sender, receiver) = oneshot::channel();
        self.inner
            .pending
            .lock()
            .map_err(|_| "MCP call table lock poisoned".to_string())?
            .insert(id.clone(), sender);
        let _guard = PendingGuard {
            inner: &self.inner,
            id: id.clone(),
        };
        app.emit(
            CALL_EVENT,
            json!({ "id": id, "name": name, "arguments": arguments }),
        )
        .map_err(|error| format!("could not reach the Witness window: {error}"))?;
        match tokio::time::timeout(CALL_TIMEOUT, receiver).await {
            Ok(Ok(outcome)) => outcome,
            Ok(Err(_)) => Err("the Witness window closed before the tool finished".into()),
            Err(_) => Err(format!(
                "{name} did not finish within {} minutes",
                CALL_TIMEOUT.as_secs() / 60
            )),
        }
    }
}

struct PendingGuard<'a> {
    inner: &'a Inner,
    id: String,
}

impl Drop for PendingGuard<'_> {
    fn drop(&mut self) {
        if let Ok(mut pending) = self.inner.pending.lock() {
            pending.remove(&self.id);
        }
    }
}

pub fn endpoint_url(port: u16) -> String {
    format!("http://127.0.0.1:{port}{ENDPOINT_PATH}")
}

pub fn generate_token() -> String {
    format!("wns_{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple())
}

fn not_ready() -> (i64, String) {
    (
        -32603,
        "the Witness window has not finished loading; try again in a moment".into(),
    )
}

fn visible_tools(catalog: &Catalog, read_only: bool) -> impl Iterator<Item = &McpToolDefinition> {
    catalog
        .tools
        .iter()
        .filter(move |tool| !read_only || tool.read_only)
}

fn tool_json(tool: &McpToolDefinition) -> Value {
    let mut annotations = json!({
        "readOnlyHint": tool.read_only,
        "destructiveHint": tool.destructive,
        "openWorldHint": tool.open_world,
    });
    if !tool.title.is_empty() {
        annotations["title"] = Value::String(tool.title.clone());
    }
    let mut value = json!({
        "name": tool.name,
        "description": tool.description,
        "inputSchema": tool.input_schema,
        "annotations": annotations,
    });
    if !tool.title.is_empty() {
        value["title"] = Value::String(tool.title.clone());
    }
    value
}

fn tool_result(text: &str, is_error: bool) -> Value {
    json!({
        "content": [{ "type": "text", "text": text }],
        "isError": is_error,
    })
}

fn result_text(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

fn rpc_error(id: Value, code: i64, message: &str) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
}

fn is_loopback_host(host: &str) -> bool {
    matches!(host, "127.0.0.1" | "localhost" | "[::1]" | "::1")
}

fn split_host_port(value: &str) -> (&str, Option<&str>) {
    if let Some(rest) = value.strip_prefix('[') {
        if let Some(end) = rest.find(']') {
            let host = &value[..end + 2];
            let port = rest[end + 1..].strip_prefix(':');
            return (host, port);
        }
    }
    match value.rsplit_once(':') {
        Some((host, port)) if !host.contains(':') => (host, Some(port)),
        _ => (value, None),
    }
}

fn host_allowed(headers: &::http::HeaderMap, port: u16) -> bool {
    let Some(host) = headers.get(header::HOST).and_then(|v| v.to_str().ok()) else {
        return false;
    };
    let (name, host_port) = split_host_port(host.trim());
    is_loopback_host(&name.to_ascii_lowercase())
        && host_port.is_none_or(|value| value == port.to_string())
}

fn origin_allowed(headers: &::http::HeaderMap) -> bool {
    let Some(origin) = headers.get(header::ORIGIN) else {
        return true;
    };
    let Ok(origin) = origin.to_str() else {
        return false;
    };
    let Some(rest) = origin
        .strip_prefix("http://")
        .or_else(|| origin.strip_prefix("https://"))
    else {
        return false;
    };
    let (name, _) = split_host_port(rest.trim_end_matches('/'));
    is_loopback_host(&name.to_ascii_lowercase())
}

fn bearer_matches(headers: &::http::HeaderMap, token: &str) -> bool {
    if token.is_empty() {
        return false;
    }
    let Some(value) = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
    else {
        return false;
    };
    let Some(presented) = value
        .strip_prefix("Bearer ")
        .or_else(|| value.strip_prefix("bearer "))
    else {
        return false;
    };
    constant_time_eq(presented.trim().as_bytes(), token.as_bytes())
}

fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    left.iter()
        .zip(right)
        .fold(0_u8, |acc, (a, b)| acc | (a ^ b))
        == 0
}

struct HttpReply {
    status: StatusCode,
    content_type: Option<&'static str>,
    headers: Vec<(&'static str, String)>,
    body: Vec<u8>,
}

impl HttpReply {
    fn text(status: StatusCode, body: &str) -> Self {
        Self {
            status,
            content_type: Some("text/plain; charset=utf-8"),
            headers: Vec::new(),
            body: body.as_bytes().to_vec(),
        }
    }

    fn json(status: StatusCode, body: &Value) -> Self {
        Self {
            status,
            content_type: Some("application/json"),
            headers: Vec::new(),
            body: body.to_string().into_bytes(),
        }
    }

    fn empty(status: StatusCode) -> Self {
        Self {
            status,
            content_type: None,
            headers: Vec::new(),
            body: Vec::new(),
        }
    }

    fn with_header(mut self, name: &'static str, value: &str) -> Self {
        self.headers.push((name, value.to_string()));
        self
    }

    fn into_bytes(self, keep_alive: bool) -> Vec<u8> {
        let mut head = format!(
            "HTTP/1.1 {} {}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: {}\r\n",
            self.status.as_u16(),
            self.status.canonical_reason().unwrap_or(""),
            self.body.len(),
            if keep_alive { "keep-alive" } else { "close" },
        );
        if let Some(content_type) = self.content_type {
            head.push_str(&format!("Content-Type: {content_type}\r\n"));
        }
        for (name, value) in &self.headers {
            head.push_str(&format!("{name}: {value}\r\n"));
        }
        head.push_str("\r\n");
        let mut bytes = head.into_bytes();
        bytes.extend_from_slice(&self.body);
        bytes
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ACCESS_TOKEN: &str = "wns-test-access-token";
    const PORT: u16 = DEFAULT_PORT;
    const INSTRUCTIONS: &str = "Read the project scope before sending traffic.";

    fn tool(name: &str, read_only: bool) -> McpToolDefinition {
        McpToolDefinition {
            name: name.into(),
            description: format!("Runs {name}."),
            input_schema: json!({ "type": "object", "properties": {} }),
            title: String::new(),
            read_only,
            destructive: false,
            open_world: false,
        }
    }

    fn catalog() -> Vec<McpToolDefinition> {
        vec![
            tool("history_search", true),
            McpToolDefinition {
                title: "Clear History".into(),
                destructive: true,
                ..tool("history_clear", false)
            },
        ]
    }

    fn server(read_only: bool) -> McpServer {
        let server = McpServer::new();
        server.register_catalog(catalog(), INSTRUCTIONS.into());
        *server.inner.config.write().unwrap() = Config {
            token: ACCESS_TOKEN.into(),
            read_only,
        };
        server
    }

    async fn rpc(server: &McpServer, message: Value) -> Option<Value> {
        server.handle_message(message, &server.config()).await
    }

    async fn call(server: &McpServer, method: &str, params: Value) -> Value {
        rpc(
            server,
            json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": params }),
        )
        .await
        .expect("a request with an id gets a reply")
    }

    fn request() -> ::http::request::Builder {
        Request::builder()
            .method("POST")
            .uri(ENDPOINT_PATH)
            .header("host", format!("127.0.0.1:{PORT}"))
            .header("authorization", format!("Bearer {ACCESS_TOKEN}"))
            .header("content-type", "application/json")
    }

    fn ping() -> Vec<u8> {
        br#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#.to_vec()
    }

    fn header<'a>(reply: &'a HttpReply, name: &str) -> Option<&'a str> {
        reply
            .headers
            .iter()
            .find(|(candidate, _)| candidate.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }

    fn body(reply: &HttpReply) -> Value {
        serde_json::from_slice(&reply.body).expect("reply body is JSON")
    }

    fn tool_names(reply: &Value) -> Vec<&str> {
        reply["result"]["tools"]
            .as_array()
            .expect("tools array")
            .iter()
            .map(|tool| tool["name"].as_str().expect("tool name"))
            .collect()
    }

    fn free_loopback_port() -> u16 {
        std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .and_then(|listener| listener.local_addr())
            .expect("reserve a loopback port")
            .port()
    }

    mod handle_http {
        use super::*;

        #[tokio::test]
        async fn rejects_a_host_header_that_is_not_loopback_on_the_server_port() {
            let cases = [
                ("missing", None),
                ("another host", Some(format!("api.example.com:{PORT}"))),
                ("another port", Some("127.0.0.1:8080".to_string())),
                (
                    "a loopback lookalike",
                    Some(format!("127.0.0.1.example.com:{PORT}")),
                ),
            ];
            let server = server(false);

            for (name, host) in cases {
                let mut builder = request();
                builder.headers_mut().unwrap().remove("host");
                if let Some(host) = host {
                    builder = builder.header("host", host);
                }

                let reply = server
                    .handle_http(builder.body(ping()).unwrap(), PORT)
                    .await;

                assert_eq!(reply.status, StatusCode::FORBIDDEN, "{name}");
            }
        }

        #[tokio::test]
        async fn accepts_each_loopback_spelling_of_the_host() {
            let hosts = [
                format!("127.0.0.1:{PORT}"),
                format!("localhost:{PORT}"),
                format!("LOCALHOST:{PORT}"),
                format!("[::1]:{PORT}"),
                "localhost".to_string(),
            ];
            let server = server(false);

            for host in hosts {
                let mut builder = request();
                builder.headers_mut().unwrap().remove("host");

                let reply = server
                    .handle_http(builder.header("host", &host).body(ping()).unwrap(), PORT)
                    .await;

                assert_eq!(reply.status, StatusCode::OK, "{host}");
            }
        }

        #[tokio::test]
        async fn rejects_browser_requests_from_a_non_loopback_origin() {
            let cases = [
                (
                    "loopback dev server",
                    "http://localhost:5173",
                    StatusCode::OK,
                ),
                (
                    "remote site",
                    "https://app.example.com",
                    StatusCode::FORBIDDEN,
                ),
                ("opaque origin", "null", StatusCode::FORBIDDEN),
            ];
            let server = server(false);

            for (name, origin, expected) in cases {
                let request = request().header("origin", origin).body(ping()).unwrap();

                let reply = server.handle_http(request, PORT).await;

                assert_eq!(reply.status, expected, "{name}");
            }
        }

        #[tokio::test]
        async fn rejects_requests_without_the_access_token() {
            let cases = [
                ("no header", None),
                ("wrong token", Some("Bearer wns-other-token")),
                ("another scheme", Some("Basic d2l0bmVzczp0b2tlbg==")),
            ];
            let server = server(false);

            for (name, authorization) in cases {
                let mut builder = request();
                builder.headers_mut().unwrap().remove("authorization");
                if let Some(value) = authorization {
                    builder = builder.header("authorization", value);
                }

                let reply = server
                    .handle_http(builder.body(ping()).unwrap(), PORT)
                    .await;

                assert_eq!(reply.status, StatusCode::UNAUTHORIZED, "{name}");
                assert!(header(&reply, "WWW-Authenticate").is_some(), "{name}");
            }
        }

        #[tokio::test]
        async fn rejects_every_request_while_no_access_token_is_configured() {
            let server = server(false);
            server.inner.config.write().unwrap().token.clear();
            let request = request()
                .header("authorization", "Bearer ")
                .body(ping())
                .unwrap();

            let reply = server.handle_http(request, PORT).await;

            assert_eq!(reply.status, StatusCode::UNAUTHORIZED);
        }

        #[tokio::test]
        async fn answers_not_found_outside_the_mcp_endpoint() {
            let request = request().uri("/admin").body(ping()).unwrap();

            let reply = server(false).handle_http(request, PORT).await;

            assert_eq!(reply.status, StatusCode::NOT_FOUND);
        }

        #[tokio::test]
        async fn allows_only_post() {
            let request = request().method("GET").body(Vec::new()).unwrap();

            let reply = server(false).handle_http(request, PORT).await;

            assert_eq!(reply.status, StatusCode::METHOD_NOT_ALLOWED);
            assert_eq!(header(&reply, "Allow"), Some("POST"));
        }

        #[tokio::test]
        async fn answers_a_body_that_is_not_json_with_a_parse_error() {
            let request = request().body(b"{\"jsonrpc\":".to_vec()).unwrap();

            let reply = server(false).handle_http(request, PORT).await;

            assert_eq!(reply.status, StatusCode::BAD_REQUEST);
            assert_eq!(body(&reply)["error"]["code"], -32700);
        }

        #[tokio::test]
        async fn accepts_a_notification_without_a_response_body() {
            let notification = br#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#;
            let request = request().body(notification.to_vec()).unwrap();

            let reply = server(false).handle_http(request, PORT).await;

            assert_eq!(reply.status, StatusCode::ACCEPTED);
            assert!(reply.body.is_empty());
        }

        #[tokio::test]
        async fn answers_each_request_in_a_batch_and_skips_its_notifications() {
            let batch = json!([
                { "jsonrpc": "2.0", "id": "first", "method": "ping" },
                { "jsonrpc": "2.0", "method": "notifications/initialized" },
                { "jsonrpc": "2.0", "id": "second", "method": "ping" }
            ]);
            let request = request().body(batch.to_string().into_bytes()).unwrap();

            let reply = server(false).handle_http(request, PORT).await;

            let ids: Vec<Value> = body(&reply)
                .as_array()
                .expect("batch reply")
                .iter()
                .map(|reply| reply["id"].clone())
                .collect();
            assert_eq!(ids, [json!("first"), json!("second")]);
        }
    }

    mod initialize {
        use super::*;

        #[tokio::test]
        async fn agrees_to_a_supported_protocol_version_the_client_requests() {
            let requested = SUPPORTED_PROTOCOL_VERSIONS[1];

            let reply = call(
                &server(false),
                "initialize",
                json!({ "protocolVersion": requested }),
            )
            .await;

            assert_eq!(reply["result"]["protocolVersion"], requested);
        }

        #[tokio::test]
        async fn offers_the_newest_version_when_the_requested_one_is_unsupported() {
            let reply = call(
                &server(false),
                "initialize",
                json!({ "protocolVersion": "2024-01-01" }),
            )
            .await;

            assert_eq!(
                reply["result"]["protocolVersion"],
                SUPPORTED_PROTOCOL_VERSIONS[0]
            );
        }

        #[tokio::test]
        async fn sends_the_instructions_registered_with_the_catalog() {
            let reply = call(&server(false), "initialize", json!({})).await;

            assert_eq!(reply["result"]["instructions"], INSTRUCTIONS);
        }

        #[tokio::test]
        async fn records_the_client_name_and_version_in_the_status() {
            let server = server(false);

            call(
                &server,
                "initialize",
                json!({ "clientInfo": { "name": "claude-code", "version": "2.1.0" } }),
            )
            .await;

            assert_eq!(
                server.status().await.last_client.as_deref(),
                Some("claude-code 2.1.0")
            );
        }
    }

    mod handle_message {
        use super::*;

        #[tokio::test]
        async fn answers_an_unknown_method_with_method_not_found() {
            let reply = call(&server(false), "resources/list", json!({})).await;

            assert_eq!(reply["error"]["code"], -32601);
        }

        #[tokio::test]
        async fn ignores_an_unknown_notification() {
            let reply = rpc(
                &server(false),
                json!({ "jsonrpc": "2.0", "method": "notifications/cancelled" }),
            )
            .await;

            assert_eq!(reply, None);
        }

        #[tokio::test]
        async fn echoes_the_request_id_in_the_reply() {
            let reply = rpc(
                &server(false),
                json!({ "jsonrpc": "2.0", "id": "request-7", "method": "ping" }),
            )
            .await
            .unwrap();

            assert_eq!(reply["id"], "request-7");
        }
    }

    mod tools_list {
        use super::*;

        #[tokio::test]
        async fn describes_each_tool_with_its_behaviour_hints() {
            let reply = call(&server(false), "tools/list", json!({})).await;

            let clear = &reply["result"]["tools"][1];
            assert_eq!(clear["name"], "history_clear");
            assert_eq!(clear["title"], "Clear History");
            assert_eq!(
                clear["annotations"],
                json!({
                    "readOnlyHint": false,
                    "destructiveHint": true,
                    "openWorldHint": false,
                    "title": "Clear History"
                })
            );
        }

        #[tokio::test]
        async fn hides_tools_that_change_state_in_read_only_mode() {
            let reply = call(&server(true), "tools/list", json!({})).await;

            assert_eq!(tool_names(&reply), ["history_search"]);
        }

        #[tokio::test]
        async fn waits_for_the_window_to_register_its_catalog() {
            let server = McpServer::new();
            let pending = tokio::spawn({
                let server = server.clone();
                async move { call(&server, "tools/list", json!({})).await }
            });

            server.register_catalog(catalog(), INSTRUCTIONS.into());

            let reply = pending.await.unwrap();
            assert_eq!(tool_names(&reply), ["history_search", "history_clear"]);
        }
    }

    mod tools_call {
        use super::*;

        #[tokio::test]
        async fn rejects_an_unknown_tool_as_invalid_params() {
            let reply = call(
                &server(false),
                "tools/call",
                json!({ "name": "shell_exec" }),
            )
            .await;

            assert_eq!(reply["error"]["code"], -32602);
        }

        #[tokio::test]
        async fn rejects_a_call_without_a_tool_name_as_invalid_params() {
            let reply = call(&server(false), "tools/call", json!({ "arguments": {} })).await;

            assert_eq!(reply["error"]["code"], -32602);
        }

        #[tokio::test]
        async fn rejects_arguments_that_are_not_an_object_as_invalid_params() {
            let params = json!({ "name": "history_search", "arguments": ["example.com"] });

            let reply = call(&server(false), "tools/call", params).await;

            assert_eq!(reply["error"]["code"], -32602);
        }

        #[tokio::test]
        async fn refuses_a_state_changing_tool_in_read_only_mode_as_a_tool_error() {
            let server = server(true);

            let reply = call(&server, "tools/call", json!({ "name": "history_clear" })).await;

            assert_eq!(reply["result"]["isError"], true);
            assert_eq!(server.status().await.call_count, 0);
        }

        #[tokio::test]
        async fn reports_an_unreachable_window_as_a_tool_error() {
            let reply = call(
                &server(false),
                "tools/call",
                json!({ "name": "history_search", "arguments": { "query": "example.com" } }),
            )
            .await;

            assert_eq!(reply["result"]["isError"], true);
            assert!(reply.get("error").is_none());
        }

        #[tokio::test]
        async fn records_the_call_in_the_status() {
            let server = server(false);

            call(&server, "tools/call", json!({ "name": "history_search" })).await;

            let status = server.status().await;
            assert_eq!(status.call_count, 1);
            assert_eq!(status.last_tool.as_deref(), Some("history_search"));
        }
    }

    mod complete_call {
        use super::*;

        fn waiting_call(server: &McpServer, id: &str) -> oneshot::Receiver<CallOutcome> {
            let (sender, receiver) = oneshot::channel();
            server
                .inner
                .pending
                .lock()
                .unwrap()
                .insert(id.into(), sender);
            receiver
        }

        #[tokio::test]
        async fn delivers_the_outcome_to_the_waiting_call() {
            let server = server(false);
            let receiver = waiting_call(&server, "call-1");

            let delivered = server.complete_call("call-1", Ok(json!({ "entries": 3 })));

            assert!(delivered);
            assert_eq!(receiver.await.unwrap(), Ok(json!({ "entries": 3 })));
        }

        #[tokio::test]
        async fn reports_a_call_that_is_unknown_or_already_completed() {
            let server = server(false);
            let _receiver = waiting_call(&server, "call-1");
            server.complete_call("call-1", Ok(Value::Null));

            assert!(!server.complete_call("call-1", Ok(Value::Null)));
            assert!(!server.complete_call("call-2", Ok(Value::Null)));
        }
    }

    mod apply {
        use super::*;

        fn mcp_settings(enabled: bool, port: u16, token: &str) -> SettingsState {
            SettingsState {
                mcp_enabled: enabled,
                mcp_port: port,
                mcp_token: token.into(),
                ..SettingsState::default()
            }
        }

        #[tokio::test]
        async fn refuses_to_start_without_an_access_token() {
            let server = McpServer::new();

            let result = server.apply(&mcp_settings(true, DEFAULT_PORT, " ")).await;

            assert!(result.is_err());
            assert!(!server.status().await.running);
        }

        #[tokio::test]
        async fn starts_serving_on_the_configured_loopback_port() {
            let server = McpServer::new();
            let port = free_loopback_port();

            server
                .apply(&mcp_settings(true, port, ACCESS_TOKEN))
                .await
                .expect("start the MCP server");

            let status = server.status().await;
            assert_eq!(status.url, Some(endpoint_url(port)));
            assert!(TcpStream::connect((Ipv4Addr::LOCALHOST, port))
                .await
                .is_ok());
            server
                .apply(&mcp_settings(false, port, ACCESS_TOKEN))
                .await
                .unwrap();
        }

        #[tokio::test]
        async fn stops_serving_when_disabled() {
            let server = McpServer::new();
            let port = free_loopback_port();
            server
                .apply(&mcp_settings(true, port, ACCESS_TOKEN))
                .await
                .expect("start the MCP server");

            server
                .apply(&mcp_settings(false, port, ACCESS_TOKEN))
                .await
                .expect("stop the MCP server");

            assert!(!server.status().await.running);
        }

        #[tokio::test]
        async fn reports_a_port_that_is_already_in_use() {
            let occupant = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
            let port = occupant.local_addr().unwrap().port();
            let server = McpServer::new();

            let result = server.apply(&mcp_settings(true, port, ACCESS_TOKEN)).await;

            assert!(result.is_err());
            assert!(server.status().await.error.is_some());
        }

        #[tokio::test]
        async fn applies_read_only_mode_to_the_visible_tool_count() {
            let server = McpServer::new();
            server.register_catalog(catalog(), INSTRUCTIONS.into());
            let settings = SettingsState {
                mcp_read_only: true,
                ..mcp_settings(false, DEFAULT_PORT, ACCESS_TOKEN)
            };

            server.apply(&settings).await.unwrap();

            assert_eq!(server.status().await.tool_count, 1);
        }
    }

    mod connection {
        use super::*;

        async fn serving() -> (TcpStream, CancellationToken) {
            let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
            let port = listener.local_addr().unwrap().port();
            let server = server(false);
            let cancellation = CancellationToken::new();
            tokio::spawn(server.serve(listener, cancellation.clone()));
            let stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port))
                .await
                .unwrap();
            (stream, cancellation)
        }

        fn post(stream: &TcpStream, body: &str) -> Vec<u8> {
            let port = stream.peer_addr().unwrap().port();
            format!(
                "POST /mcp HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {ACCESS_TOKEN}\r\n\
                 Content-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            )
            .into_bytes()
        }

        async fn read_response(stream: &mut TcpStream) -> (u16, Vec<u8>) {
            let mut buffer = Vec::new();
            let mut chunk = [0_u8; 4096];
            loop {
                if let Some(end) = buffer.windows(4).position(|w| w == b"\r\n\r\n") {
                    let head = String::from_utf8_lossy(&buffer[..end]).to_string();
                    let length: usize = head
                        .lines()
                        .find_map(|line| line.strip_prefix("Content-Length: "))
                        .and_then(|value| value.trim().parse().ok())
                        .unwrap_or(0);
                    if buffer.len() >= end + 4 + length {
                        let status = head[9..12].parse().expect("status code");
                        return (status, buffer[end + 4..end + 4 + length].to_vec());
                    }
                }
                let read = stream.read(&mut chunk).await.expect("read response");
                assert!(read > 0, "connection closed before a full response");
                buffer.extend_from_slice(&chunk[..read]);
            }
        }

        #[tokio::test]
        async fn serves_several_requests_on_one_keep_alive_connection() {
            let (mut stream, cancellation) = serving().await;

            for id in [1, 2] {
                let message = format!(r#"{{"jsonrpc":"2.0","id":{id},"method":"ping"}}"#);
                stream.write_all(&post(&stream, &message)).await.unwrap();

                let (status, body) = read_response(&mut stream).await;

                assert_eq!(status, 200);
                assert_eq!(serde_json::from_slice::<Value>(&body).unwrap()["id"], id);
            }
            cancellation.cancel();
        }

        #[tokio::test]
        async fn rejects_headers_larger_than_the_limit() {
            let (mut stream, cancellation) = serving().await;
            let mut oversized = b"POST /mcp HTTP/1.1\r\nX-Padding: ".to_vec();
            oversized.resize(MAX_HEADER_BYTES + 1, b'a');

            stream.write_all(&oversized).await.unwrap();

            assert_eq!(read_response(&mut stream).await.0, 413);
            cancellation.cancel();
        }

        #[tokio::test]
        async fn rejects_a_request_that_is_not_http() {
            let (mut stream, cancellation) = serving().await;
            // The opening bytes of a TLS ClientHello, sent by a client configured for https.
            let tls_client_hello = b"\x16\x03\x01\x02\x00\x01\x00\x01\xfc\x03\x03";

            stream.write_all(tls_client_hello).await.unwrap();

            assert_eq!(read_response(&mut stream).await.0, 400);
            cancellation.cancel();
        }
    }

    mod generate_token {
        use super::*;

        #[test]
        fn produces_a_different_prefixed_token_each_time() {
            let first = generate_token();
            let second = generate_token();

            assert!(first.starts_with("wns_"));
            assert_ne!(first, second);
        }
    }
}
