use std::{
    path::{Path, PathBuf},
    sync::OnceLock,
    time::Duration,
};

use anyhow::{anyhow, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

use crate::logging;
use crate::state::{SettingsState, AI_REQUEST_TIMEOUT_MAX_SECONDS};

const AI_CREDENTIAL_CLIENT: &[u8] = b"witness-ai";
const AI_CREDENTIAL_KEY: &[u8] = b"provider-api-key";
const AI_CREDENTIAL_PASSWORD: &str =
    "nrMUx77m9d6xVTX3jbPpN9gg$6GYMhN2NEZAS9%PHT#^tLJh9SjGBv795%4a!AA!";
const ANTHROPIC_VERSION: &str = "2023-06-01";
const ANTHROPIC_MAX_TOKENS: u32 = 8192;

const AI_MAX_CONVERSATION_MESSAGES: usize = 1_500;

static AI_CLIENT: OnceLock<reqwest::Client> = OnceLock::new();

fn ai_client() -> &'static reqwest::Client {
    AI_CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            .timeout(Duration::from_secs(AI_REQUEST_TIMEOUT_MAX_SECONDS))
            .build()
            .expect("AI HTTP client must build")
    })
}

fn request_timeout(seconds: u64) -> Duration {
    Duration::from_secs(seconds.clamp(1, AI_REQUEST_TIMEOUT_MAX_SECONDS))
}

fn conversation_limit_error(message_count: usize) -> Result<()> {
    if message_count > AI_MAX_CONVERSATION_MESSAGES {
        Err(anyhow!(
            "AI conversation is too long; start a new conversation"
        ))
    } else {
        Ok(())
    }
}

fn transport_error(error: reqwest::Error) -> anyhow::Error {
    if error.is_timeout() {
        anyhow!("AI provider request timed out")
    } else {
        anyhow!(error)
    }
}

async fn read_provider_body(call: reqwest::RequestBuilder) -> Result<(u16, Vec<u8>)> {
    let response = call.send().await.map_err(transport_error)?;
    let status = response.status().as_u16();
    let bytes = response.bytes().await.map_err(transport_error)?.to_vec();
    Ok((status, bytes))
}

pub struct AiCredentialStore {
    stronghold: tauri_plugin_stronghold::stronghold::Stronghold,
    snapshot_path: PathBuf,
}

impl AiCredentialStore {
    pub fn open(snapshot_path: &Path, salt_path: &Path) -> Result<Self> {
        let password =
            tauri_plugin_stronghold::kdf::KeyDerivation::argon2(AI_CREDENTIAL_PASSWORD, salt_path);
        let stronghold =
            tauri_plugin_stronghold::stronghold::Stronghold::new(snapshot_path, password)
                .map_err(|error| anyhow!("could not open AI credential store: {error}"))?;
        if stronghold.load_client(AI_CREDENTIAL_CLIENT).is_err() {
            stronghold
                .create_client(AI_CREDENTIAL_CLIENT)
                .map_err(|error| anyhow!("could not create AI credential store: {error}"))?;
        }
        Ok(Self {
            stronghold,
            snapshot_path: snapshot_path.to_path_buf(),
        })
    }

    fn store(&self) -> Result<iota_stronghold::Store> {
        self.stronghold
            .get_client(AI_CREDENTIAL_CLIENT)
            .map(|client| client.store())
            .map_err(|error| anyhow!("could not access AI credential store: {error}"))
    }

    pub fn save_key(&self, key: &str) -> Result<()> {
        if key.is_empty() {
            return Err(anyhow!("AI API key cannot be empty"));
        }
        let store = self.store()?;
        let previous = store
            .get(AI_CREDENTIAL_KEY)
            .map_err(|error| anyhow!("could not read existing AI API key: {error}"))?;
        store
            .insert(AI_CREDENTIAL_KEY.to_vec(), key.as_bytes().to_vec(), None)
            .map_err(|error| anyhow!("could not save AI API key: {error}"))?;
        if let Err(error) = self.stronghold.save() {
            match previous {
                Some(previous) => {
                    store
                        .insert(AI_CREDENTIAL_KEY.to_vec(), previous, None)
                        .map_err(|restore_error| {
                            anyhow!(
                                "could not commit AI API key ({error}) or restore the previous key in memory ({restore_error})"
                            )
                        })?;
                }
                None => {
                    store.delete(AI_CREDENTIAL_KEY).map_err(|restore_error| {
                        anyhow!(
                            "could not commit AI API key ({error}) or restore the empty key state in memory ({restore_error})"
                        )
                    })?;
                }
            }
            return Err(anyhow!("could not commit AI API key: {error}"));
        }
        Ok(())
    }

    pub fn key(&self) -> Result<String> {
        let Some(value) = self
            .store()?
            .get(AI_CREDENTIAL_KEY)
            .map_err(|error| anyhow!("could not read AI API key: {error}"))?
        else {
            return Ok(String::new());
        };
        String::from_utf8(value).map_err(|_| anyhow!("stored AI API key is invalid"))
    }

    pub fn delete_key(&self) -> Result<()> {
        self.store()?
            .delete(AI_CREDENTIAL_KEY)
            .map_err(|error| anyhow!("could not delete AI API key: {error}"))?;
        match std::fs::remove_file(&self.snapshot_path) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(remove_error) => self.stronghold.save().map_err(|save_error| {
                anyhow!(
                    "could not remove AI credential snapshot ({remove_error}) or commit deletion ({save_error})"
                )
            }),
        }
    }
}

pub fn mask_key(key: &str) -> (String, String) {
    let characters: Vec<char> = key.chars().collect();
    if characters.len() < 7 {
        return ("•••".into(), "•••".into());
    }
    (
        characters.iter().take(3).collect(),
        characters
            .iter()
            .rev()
            .take(3)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect(),
    )
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AiChatMessage {
    pub role: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none", alias = "tool_calls")]
    pub tool_calls: Option<Vec<AiToolCall>>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        alias = "tool_call_id"
    )]
    pub tool_call_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AiToolCall {
    pub id: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub function: AiFunctionCall,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AiFunctionCall {
    pub name: String,
    pub arguments: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AiToolDefinition {
    #[serde(rename = "type")]
    pub kind: String,
    pub function: AiFunctionDefinition,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AiFunctionDefinition {
    pub name: String,
    pub description: String,
    pub parameters: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AiInferenceRequest {
    #[serde(default)]
    pub request_id: Option<String>,
    pub messages: Vec<AiChatMessage>,
    #[serde(default)]
    pub tools: Vec<AiToolDefinition>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AiInferenceResponse {
    pub message: AiChatMessage,
    pub finish_reason: Option<String>,
    pub usage: Option<AiUsage>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AiUsage {
    #[serde(alias = "prompt_tokens")]
    pub prompt_tokens: Option<u64>,
    #[serde(alias = "completion_tokens")]
    pub completion_tokens: Option<u64>,
    #[serde(alias = "total_tokens")]
    pub total_tokens: Option<u64>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AiConnectionResult {
    pub ok: bool,
    pub message: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ProviderKind {
    OpenAiChat,
    AnthropicMessages,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ProviderEndpoint {
    kind: ProviderKind,
    url: String,
}

#[derive(Debug, Deserialize)]
struct ProviderResponse {
    choices: Vec<ProviderChoice>,
    #[serde(default)]
    usage: Option<AiUsage>,
}

#[derive(Debug, Deserialize)]
struct ProviderChoice {
    message: AiChatMessage,
    #[serde(default)]
    finish_reason: Option<String>,
}

#[derive(Debug, Deserialize)]
struct AnthropicResponse {
    #[serde(default)]
    content: Vec<AnthropicBlock>,
    #[serde(default)]
    stop_reason: Option<String>,
    #[serde(default)]
    usage: Option<AnthropicUsage>,
}

#[derive(Debug, Deserialize)]
struct AnthropicBlock {
    #[serde(rename = "type")]
    kind: String,
    #[serde(default)]
    text: Option<String>,
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    input: Option<Value>,
}

#[derive(Debug, Deserialize)]
struct AnthropicUsage {
    #[serde(default)]
    input_tokens: Option<u64>,
    #[serde(default)]
    output_tokens: Option<u64>,
}

fn is_anthropic_provider(base_url: &str) -> bool {
    base_url.to_ascii_lowercase().contains("anthropic")
}

fn provider_endpoint(base_url: &str) -> Result<ProviderEndpoint> {
    let trimmed = base_url.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return Err(anyhow!("AI Base URL is not configured"));
    }
    let parsed = reqwest::Url::parse(trimmed).map_err(|_| anyhow!("AI Base URL is invalid"))?;
    let host = parsed
        .host_str()
        .ok_or_else(|| anyhow!("AI Base URL must include a host"))?;
    let local_http = parsed.scheme() == "http" && matches!(host, "localhost" | "127.0.0.1" | "::1");
    if parsed.scheme() != "https" && !local_http {
        return Err(anyhow!(
            "AI Base URL must use HTTPS, except for local endpoints"
        ));
    }
    if is_anthropic_provider(trimmed) {
        return Ok(ProviderEndpoint {
            kind: ProviderKind::AnthropicMessages,
            url: anthropic_messages_url(parsed),
        });
    }
    let url = if trimmed.ends_with("/chat/completions") {
        trimmed.to_string()
    } else {
        format!("{trimmed}/chat/completions")
    };
    Ok(ProviderEndpoint {
        kind: ProviderKind::OpenAiChat,
        url,
    })
}

fn anthropic_messages_url(mut parsed: reqwest::Url) -> String {
    let path = parsed.path().trim_end_matches('/').to_string();
    let next = if path.ends_with("/v1/messages") {
        path
    } else if path.ends_with("/v1") {
        format!("{path}/messages")
    } else if path.is_empty() {
        "/v1/messages".to_string()
    } else {
        format!("{path}/v1/messages")
    };
    parsed.set_path(&next);
    parsed.to_string()
}

pub fn validate_base_url(base_url: &str) -> Result<()> {
    provider_endpoint(base_url).map(|_| ())
}

pub fn key_origin(base_url: &str) -> Option<String> {
    provider_endpoint(base_url).ok()?;
    let parsed = reqwest::Url::parse(base_url.trim().trim_end_matches('/')).ok()?;
    Some(parsed.origin().ascii_serialization())
}

fn ensure_key_matches_base_url(settings: &SettingsState) -> Result<()> {
    let current =
        key_origin(&settings.ai_base_url).ok_or_else(|| anyhow!("AI Base URL is invalid"))?;
    let saved = settings.ai_api_key_origin.as_str();
    if saved == current {
        return Ok(());
    }
    if saved.is_empty() {
        return Err(anyhow!(
            "The saved API key is not linked to a provider host, so Witness did not send it. Re-enter the API key in Settings → AI Inference to use it with {current}."
        ));
    }
    Err(anyhow!(
        "The saved API key was entered for {saved}, but the AI Base URL now points to {current}, so Witness did not send it. Re-enter the API key in Settings → AI Inference to use it with {current}."
    ))
}

fn request_body(
    settings: &SettingsState,
    messages: &[AiChatMessage],
    tools: &[AiToolDefinition],
) -> Value {
    let provider_messages: Vec<Value> = messages
        .iter()
        .map(|message| {
            let mut value = json!({
                "role": message.role,
                "content": message.content,
            });
            if let Some(tool_calls) = &message.tool_calls {
                value["tool_calls"] =
                    serde_json::to_value(tool_calls).unwrap_or_else(|_| json!([]));
            }
            if let Some(tool_call_id) = &message.tool_call_id {
                value["tool_call_id"] = json!(tool_call_id);
            }
            value
        })
        .collect();
    let mut body = json!({
        "model": settings.ai_model_name.trim(),
        "messages": provider_messages,
        "temperature": 0.2,
    });
    if !tools.is_empty() {
        body["tools"] = serde_json::to_value(tools).unwrap_or_else(|_| json!([]));
        body["tool_choice"] = json!("auto");
    }
    body
}

fn anthropic_request_body(
    settings: &SettingsState,
    messages: &[AiChatMessage],
    tools: &[AiToolDefinition],
) -> Result<Value> {
    let mut system = String::new();
    let mut anthropic_messages: Vec<Value> = Vec::new();
    for message in messages {
        match message.role.as_str() {
            "system" => {
                let Some(text) = nonempty_text(message.content.as_deref()) else {
                    continue;
                };
                if !system.is_empty() {
                    system.push_str("\n\n");
                }
                system.push_str(text);
            }
            "user" => {
                let Some(text) = nonempty_text(message.content.as_deref()) else {
                    continue;
                };
                push_block(
                    &mut anthropic_messages,
                    "user",
                    json!({ "type": "text", "text": text }),
                );
            }
            "assistant" => {
                for block in assistant_blocks(message) {
                    push_block(&mut anthropic_messages, "assistant", block);
                }
            }
            "tool" => {
                push_block(
                    &mut anthropic_messages,
                    "user",
                    json!({
                        "type": "tool_result",
                        "tool_use_id": message.tool_call_id.clone().unwrap_or_default(),
                        "content": message.content.clone().unwrap_or_default(),
                    }),
                );
            }
            _ => {}
        }
    }
    if anthropic_messages.is_empty() {
        return Err(anyhow!(
            "AI inference requires at least one user or assistant message"
        ));
    }
    if anthropic_messages[0]["role"] != "user" {
        anthropic_messages.insert(
            0,
            json!({
                "role": "user",
                "content": [{ "type": "text", "text": "Continue." }],
            }),
        );
    }
    let mut body = json!({
        "model": settings.ai_model_name.trim(),
        "max_tokens": ANTHROPIC_MAX_TOKENS,
        "temperature": 0.2,
        "messages": anthropic_messages,
    });
    if !system.is_empty() {
        body["system"] = json!(system);
    }
    if !tools.is_empty() {
        body["tools"] = json!(tools.iter().map(anthropic_tool).collect::<Vec<_>>());
        body["tool_choice"] = json!({ "type": "auto" });
    }
    Ok(body)
}

fn nonempty_text(value: Option<&str>) -> Option<&str> {
    value.filter(|text| !text.trim().is_empty())
}

fn push_block(messages: &mut Vec<Value>, role: &str, block: Value) {
    if let Some(last) = messages.last_mut() {
        if last["role"] == role {
            if let Some(content) = last.get_mut("content").and_then(Value::as_array_mut) {
                content.push(block);
                return;
            }
        }
    }
    messages.push(json!({
        "role": role,
        "content": [block],
    }));
}

fn assistant_blocks(message: &AiChatMessage) -> Vec<Value> {
    let mut blocks = Vec::new();
    if let Some(text) = nonempty_text(message.content.as_deref()) {
        blocks.push(json!({ "type": "text", "text": text }));
    }
    if let Some(calls) = &message.tool_calls {
        for call in calls {
            blocks.push(json!({
                "type": "tool_use",
                "id": call.id,
                "name": call.function.name,
                "input": anthropic_tool_input(&call.function.arguments),
            }));
        }
    }
    blocks
}

fn anthropic_tool_input(arguments: &str) -> Value {
    let trimmed = arguments.trim();
    if trimmed.is_empty() {
        return json!({});
    }
    match serde_json::from_str::<Value>(trimmed) {
        Ok(Value::Object(map)) => Value::Object(map),
        Ok(other) => json!({ "value": other }),
        Err(_) => json!({ "arguments": trimmed }),
    }
}

fn anthropic_tool(tool: &AiToolDefinition) -> Value {
    let mut schema = if tool.function.parameters.is_object() {
        tool.function.parameters.clone()
    } else {
        json!({ "type": "object", "properties": {} })
    };
    if schema.get("type").and_then(Value::as_str).is_none() {
        schema["type"] = json!("object");
    }
    json!({
        "name": tool.function.name,
        "description": tool.function.description,
        "input_schema": schema,
    })
}

fn authorize(
    call: reqwest::RequestBuilder,
    endpoint: &ProviderEndpoint,
    api_key: &str,
) -> reqwest::RequestBuilder {
    match endpoint.kind {
        ProviderKind::OpenAiChat => call.bearer_auth(api_key),
        ProviderKind::AnthropicMessages => call
            .header("x-api-key", api_key)
            .header("anthropic-version", ANTHROPIC_VERSION),
    }
}

fn parse_provider_response(kind: ProviderKind, body_bytes: &[u8]) -> Result<AiInferenceResponse> {
    match kind {
        ProviderKind::OpenAiChat => parse_openai_response(body_bytes),
        ProviderKind::AnthropicMessages => parse_anthropic_response(body_bytes),
    }
}

fn parse_openai_response(body_bytes: &[u8]) -> Result<AiInferenceResponse> {
    let body: ProviderResponse = serde_json::from_slice(body_bytes)
        .map_err(|_| anyhow!("AI provider returned an invalid inference response"))?;
    let choice = body
        .choices
        .into_iter()
        .next()
        .ok_or_else(|| anyhow!("AI provider returned no response choices"))?;
    Ok(AiInferenceResponse {
        message: choice.message,
        finish_reason: choice.finish_reason,
        usage: body.usage,
    })
}

fn parse_anthropic_response(body_bytes: &[u8]) -> Result<AiInferenceResponse> {
    let body: AnthropicResponse = serde_json::from_slice(body_bytes)
        .map_err(|_| anyhow!("AI provider returned an invalid inference response"))?;
    let mut text = String::new();
    let mut tool_calls = Vec::new();
    for block in body.content {
        match block.kind.as_str() {
            "text" => {
                if let Some(part) = block.text {
                    text.push_str(&part);
                }
            }
            "tool_use" => {
                let id = block.id.unwrap_or_default();
                let name = block.name.unwrap_or_default();
                if id.is_empty() || name.is_empty() {
                    continue;
                }
                let input = block.input.unwrap_or_else(|| json!({}));
                let arguments = serde_json::to_string(&input).unwrap_or_else(|_| "{}".into());
                tool_calls.push(AiToolCall {
                    id,
                    kind: "function".into(),
                    function: AiFunctionCall { name, arguments },
                });
            }
            _ => {}
        }
    }
    let usage = body.usage.map(|usage| {
        let total = match (usage.input_tokens, usage.output_tokens) {
            (Some(input), Some(output)) => Some(input.saturating_add(output)),
            _ => None,
        };
        AiUsage {
            prompt_tokens: usage.input_tokens,
            completion_tokens: usage.output_tokens,
            total_tokens: total,
        }
    });
    Ok(AiInferenceResponse {
        message: AiChatMessage {
            role: "assistant".into(),
            content: if text.is_empty() { None } else { Some(text) },
            tool_calls: if tool_calls.is_empty() {
                None
            } else {
                Some(tool_calls)
            },
            tool_call_id: None,
        },
        finish_reason: body.stop_reason.map(|reason| match reason.as_str() {
            "end_turn" | "stop_sequence" => "stop".into(),
            "tool_use" => "tool_calls".into(),
            "max_tokens" => "length".into(),
            other => other.to_string(),
        }),
        usage,
    })
}

pub async fn infer(
    settings: &SettingsState,
    request: AiInferenceRequest,
    api_key: String,
    cancellation: CancellationToken,
) -> Result<AiInferenceResponse> {
    let started = std::time::Instant::now();
    let _operation = logging::OperationGuard::new("ai.infer");
    if settings.ai_model_name.trim().is_empty() {
        return Err(anyhow!("AI model name is not configured"));
    }
    let endpoint = provider_endpoint(&settings.ai_base_url)?;
    if !api_key.is_empty() {
        ensure_key_matches_base_url(settings)?;
    }
    if request.messages.is_empty() {
        return Err(anyhow!("AI inference requires at least one message"));
    }
    conversation_limit_error(request.messages.len())?;
    let client = ai_client();
    let per_request_timeout = request_timeout(settings.ai_request_timeout_seconds);
    let parsed_endpoint = reqwest::Url::parse(&endpoint.url).ok();
    tracing::info!(
        target: "witness_lib::network::ai",
        phase = "request_started",
        host = parsed_endpoint.as_ref().and_then(reqwest::Url::host_str).unwrap_or("unknown"),
        path = parsed_endpoint.as_ref().map(reqwest::Url::path).unwrap_or("unknown"),
        method = "POST",
        message_count = request.messages.len(),
        tool_count = request.tools.len(),
        api_key_configured = !api_key.is_empty(),
        "AI provider request started"
    );
    let request_body = match endpoint.kind {
        ProviderKind::OpenAiChat => request_body(settings, &request.messages, &request.tools),
        ProviderKind::AnthropicMessages => {
            anthropic_request_body(settings, &request.messages, &request.tools)?
        }
    };
    let request_bytes = serde_json::to_vec(&request_body)
        .map(|body| body.len())
        .unwrap_or(0);
    let mut call = client.post(&endpoint.url).json(&request_body);
    if !api_key.is_empty() {
        call = authorize(call, &endpoint, &api_key);
    }
    let fetched = tokio::select! {
        _ = cancellation.cancelled() => return Err(anyhow!("AI inference cancelled")),
        result = tokio::time::timeout(per_request_timeout, read_provider_body(call)) => result,
    };
    let (status, body_bytes) = match fetched {
        Ok(Ok(body)) => body,
        Ok(Err(error)) => {
            tracing::error!(
                target: "witness_lib::network::ai",
                phase = "transport_failed",
                request_bytes,
                error = %error,
                duration_ms = started.elapsed().as_millis() as u64,
                "AI provider transport request failed"
            );
            return Err(error);
        }
        Err(_) => {
            tracing::warn!(
                target: "witness_lib::network::ai",
                phase = "request_timed_out",
                request_bytes,
                duration_ms = started.elapsed().as_millis() as u64,
                timeout_seconds = per_request_timeout.as_secs(),
                "AI provider request timed out"
            );
            return Err(anyhow!("AI provider request timed out"));
        }
    };
    tracing::info!(
        target: "witness_lib::network::ai",
        phase = "response_received",
        status,
        request_bytes,
        response_bytes = body_bytes.len(),
        "AI provider response received"
    );
    if !(200..300).contains(&status) {
        let body_text = String::from_utf8_lossy(&body_bytes);
        let truncated: String = body_text.chars().take(2000).collect();
        tracing::warn!(
            target: "witness_lib::network::ai",
            phase = "request_rejected",
            status,
            duration_ms = started.elapsed().as_millis() as u64,
            error_body = %truncated,
            "AI provider rejected the request"
        );
        if truncated.trim().is_empty() {
            return Err(anyhow!("AI provider returned HTTP {status}"));
        }
        return Err(anyhow!("AI provider returned HTTP {status}: {truncated}"));
    }
    let result = parse_provider_response(endpoint.kind, &body_bytes)?;
    tracing::info!(
        target: "witness_lib::network::ai",
        phase = "request_completed",
        status,
        response_bytes = body_bytes.len(),
        duration_ms = started.elapsed().as_millis() as u64,
        "AI provider request completed"
    );
    Ok(result)
}

pub async fn test_connection(
    settings: &SettingsState,
    api_key: String,
) -> Result<AiConnectionResult> {
    let request = AiInferenceRequest {
        request_id: None,
        messages: vec![AiChatMessage {
            role: "user".into(),
            content: Some("Reply with OK.".into()),
            tool_calls: None,
            tool_call_id: None,
        }],
        tools: Vec::new(),
    };
    infer(settings, request, api_key, CancellationToken::new()).await?;
    Ok(AiConnectionResult {
        ok: true,
        message: "AI provider connection succeeded".into(),
    })
}

#[cfg(test)]
mod tests {
    use ::http::{Request, StatusCode};
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpListener,
        task::JoinHandle,
    };

    use super::*;
    use crate::http::parse_request;

    const API_KEY: &str = "sk-example-0123456789";
    const OPENAI_PATH: &str = "/v1";
    /// A local gateway path; the word "anthropic" in the Base URL selects the
    /// Anthropic Messages API.
    const ANTHROPIC_PATH: &str = "/anthropic";
    const OPENAI_REPLY: &str =
        r#"{"choices":[{"message":{"role":"assistant","content":"OK"},"finish_reason":"stop"}]}"#;
    const ANTHROPIC_REPLY: &str =
        r#"{"content":[{"type":"text","text":"OK"}],"stop_reason":"end_turn"}"#;

    struct Provider {
        base_url: String,
        received: JoinHandle<Request<Vec<u8>>>,
    }

    impl Provider {
        async fn request(self) -> Request<Vec<u8>> {
            self.received.await.expect("provider task")
        }

        async fn body(self) -> Value {
            serde_json::from_slice(self.request().await.body()).expect("request body is JSON")
        }
    }

    /// Starts a provider on 127.0.0.1 that answers one request with `status` and a
    /// JSON `body`, and resolves to the request it received.
    async fn spawn_provider(path: &str, status: u16, body: &str) -> Provider {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind test provider");
        let port = listener.local_addr().expect("provider address").port();
        let reason = StatusCode::from_u16(status)
            .ok()
            .and_then(|code| code.canonical_reason())
            .unwrap_or("Unknown");
        let response = format!(
            "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        let received = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.expect("accept connection");
            let mut raw = Vec::new();
            let mut buffer = [0_u8; 4_096];
            loop {
                if let Ok(Some((request, _))) = parse_request(&raw) {
                    stream
                        .write_all(response.as_bytes())
                        .await
                        .expect("write response");
                    return request;
                }
                let read = stream.read(&mut buffer).await.expect("read request");
                assert!(read > 0, "client closed before sending a full request");
                raw.extend_from_slice(&buffer[..read]);
            }
        });
        Provider {
            base_url: format!("http://127.0.0.1:{port}{path}"),
            received,
        }
    }

    /// A provider address that accepts connections but never answers, so a test can
    /// prove that `infer` gave up before contacting it.
    struct IdleProvider {
        listener: std::net::TcpListener,
        port: u16,
    }

    impl IdleProvider {
        fn bind() -> Self {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind test provider");
            listener
                .set_nonblocking(true)
                .expect("make listener non-blocking");
            let port = listener.local_addr().expect("provider address").port();
            Self { listener, port }
        }

        fn base_url(&self, path: &str) -> String {
            format!("http://127.0.0.1:{}{path}", self.port)
        }

        fn was_contacted(&self) -> bool {
            !matches!(self.listener.accept(), Err(error) if error.kind() == std::io::ErrorKind::WouldBlock)
        }
    }

    /// Settings with the saved key linked to the Base URL's own origin.
    fn settings_for(base_url: &str) -> SettingsState {
        SettingsState {
            ai_base_url: base_url.into(),
            ai_model_name: "example-model".into(),
            ai_api_key_configured: true,
            ai_api_key_origin: key_origin(base_url).unwrap_or_default(),
            ..SettingsState::default()
        }
    }

    fn message(role: &str, content: &str) -> AiChatMessage {
        AiChatMessage {
            role: role.into(),
            content: Some(content.into()),
            tool_calls: None,
            tool_call_id: None,
        }
    }

    fn tool_call(id: &str, name: &str, arguments: &str) -> AiToolCall {
        AiToolCall {
            id: id.into(),
            kind: "function".into(),
            function: AiFunctionCall {
                name: name.into(),
                arguments: arguments.into(),
            },
        }
    }

    fn assistant_calling(calls: Vec<AiToolCall>) -> AiChatMessage {
        AiChatMessage {
            role: "assistant".into(),
            content: None,
            tool_calls: Some(calls),
            tool_call_id: None,
        }
    }

    fn tool_result(call_id: &str, content: &str) -> AiChatMessage {
        AiChatMessage {
            role: "tool".into(),
            content: Some(content.into()),
            tool_calls: None,
            tool_call_id: Some(call_id.into()),
        }
    }

    fn history_search_tool() -> AiToolDefinition {
        AiToolDefinition {
            kind: "function".into(),
            function: AiFunctionDefinition {
                name: "history_search".into(),
                description: "Search captured HTTP history".into(),
                parameters: json!({
                    "type": "object",
                    "properties": { "query": { "type": "string" } },
                    "required": ["query"]
                }),
            },
        }
    }

    fn conversation(
        messages: Vec<AiChatMessage>,
        tools: Vec<AiToolDefinition>,
    ) -> AiInferenceRequest {
        AiInferenceRequest {
            request_id: None,
            messages,
            tools,
        }
    }

    async fn infer_with(
        settings: &SettingsState,
        request: AiInferenceRequest,
        api_key: &str,
    ) -> Result<AiInferenceResponse> {
        infer(settings, request, api_key.into(), CancellationToken::new()).await
    }

    /// Sends `messages` and `tools` to a local provider and returns the JSON body it
    /// received.
    async fn sent_body(
        path: &str,
        messages: Vec<AiChatMessage>,
        tools: Vec<AiToolDefinition>,
    ) -> Value {
        let reply = if path == ANTHROPIC_PATH {
            ANTHROPIC_REPLY
        } else {
            OPENAI_REPLY
        };
        let provider = spawn_provider(path, 200, reply).await;

        infer_with(
            &settings_for(&provider.base_url),
            conversation(messages, tools),
            API_KEY,
        )
        .await
        .expect("inference succeeds");

        provider.body().await
    }

    /// Returns what `infer` makes of a provider reply with the given status and body.
    async fn infer_reply(path: &str, status: u16, body: &str) -> Result<AiInferenceResponse> {
        let provider = spawn_provider(path, status, body).await;

        infer_with(
            &settings_for(&provider.base_url),
            conversation(
                vec![message("user", "Summarise the last request")],
                Vec::new(),
            ),
            API_KEY,
        )
        .await
    }

    mod validate_base_url {
        use super::*;

        #[test]
        fn accepts_https_and_loopback_http_endpoints() {
            for base_url in [
                "https://api.example.com/v1",
                "http://localhost:11434/v1",
                "http://127.0.0.1:1234/v1",
            ] {
                assert!(validate_base_url(base_url).is_ok(), "{base_url}");
            }
        }

        #[test]
        fn rejects_unusable_or_insecure_endpoints() {
            let cases = [
                ("an empty value", "  "),
                ("text that is not a URL", "api.example.com/v1"),
                ("plain HTTP to a remote host", "http://api.example.com/v1"),
                (
                    "a host that only starts like localhost",
                    "http://localhost.example.com/v1",
                ),
                ("a scheme other than HTTP", "ftp://api.example.com/v1"),
                ("a URL without a host", "file:///etc/hosts"),
            ];

            for (name, base_url) in cases {
                assert!(validate_base_url(base_url).is_err(), "{name}");
            }
        }
    }

    mod key_origin {
        use super::*;

        #[test]
        fn reduces_the_base_url_to_its_normalised_origin() {
            let cases = [
                ("https://API.Example.com/v1/", "https://api.example.com"),
                ("https://api.example.com:443/v1", "https://api.example.com"),
                (
                    "https://api.example.com:8443/v1",
                    "https://api.example.com:8443",
                ),
                (" http://127.0.0.1:11434/v1 ", "http://127.0.0.1:11434"),
            ];

            for (base_url, expected) in cases {
                assert_eq!(
                    key_origin(base_url).as_deref(),
                    Some(expected),
                    "{base_url}"
                );
            }
        }

        #[test]
        fn is_none_for_a_base_url_that_is_not_accepted() {
            assert_eq!(key_origin("http://api.example.com/v1"), None);
        }
    }

    // Endpoint resolution is checked directly because hosted providers cannot be
    // reached from a test; the `infer` tests cover the same rules on 127.0.0.1.
    mod provider_endpoint {
        use super::*;

        #[test]
        fn resolves_the_api_endpoint_from_the_base_url() {
            let chat = ProviderKind::OpenAiChat;
            let messages = ProviderKind::AnthropicMessages;
            let cases = [
                (
                    "https://api.example.com/v1",
                    chat,
                    "https://api.example.com/v1/chat/completions",
                ),
                (
                    "https://api.example.com/v1/",
                    chat,
                    "https://api.example.com/v1/chat/completions",
                ),
                (
                    "https://api.example.com/v1/chat/completions",
                    chat,
                    "https://api.example.com/v1/chat/completions",
                ),
                (
                    "https://api.anthropic.com",
                    messages,
                    "https://api.anthropic.com/v1/messages",
                ),
                (
                    "https://api.anthropic.com/v1",
                    messages,
                    "https://api.anthropic.com/v1/messages",
                ),
                (
                    "https://api.anthropic.com/v1/messages/",
                    messages,
                    "https://api.anthropic.com/v1/messages",
                ),
                (
                    "https://gateway.example.com/anthropic",
                    messages,
                    "https://gateway.example.com/anthropic/v1/messages",
                ),
            ];

            for (base_url, kind, url) in cases {
                let expected = ProviderEndpoint {
                    kind,
                    url: url.into(),
                };

                assert_eq!(provider_endpoint(base_url).unwrap(), expected, "{base_url}");
            }
        }
    }

    mod mask_key {
        use super::*;

        #[test]
        fn reveals_only_the_first_and_last_three_characters() {
            assert_eq!(mask_key(API_KEY), ("sk-".into(), "789".into()));
            assert_eq!(mask_key("abc1234"), ("abc".into(), "234".into()));
        }

        #[test]
        fn hides_a_key_too_short_to_mask_safely() {
            assert_eq!(mask_key("abc123"), ("•••".into(), "•••".into()));
        }
    }

    mod infer_guards {
        use super::*;

        #[tokio::test]
        async fn refuses_to_send_a_saved_key_to_a_different_origin() {
            let provider = IdleProvider::bind();
            let port = provider.port;
            let cases = [
                ("another host", "https://api.example.com".to_string()),
                (
                    "another port",
                    format!("http://127.0.0.1:{}", port.wrapping_add(1)),
                ),
                ("another scheme", format!("https://127.0.0.1:{port}")),
                ("no recorded origin", String::new()),
            ];

            for (name, saved_origin) in cases {
                let settings = SettingsState {
                    ai_api_key_origin: saved_origin,
                    ..settings_for(&provider.base_url(OPENAI_PATH))
                };

                let result = infer_with(
                    &settings,
                    conversation(vec![message("user", "Hello")], Vec::new()),
                    API_KEY,
                )
                .await;

                assert!(result.is_err(), "{name}");
                assert!(!provider.was_contacted(), "{name}");
            }
        }

        #[tokio::test]
        async fn rejects_invalid_requests_before_contacting_the_provider() {
            let provider = IdleProvider::bind();
            let unnamed_model = SettingsState {
                ai_model_name: "  ".into(),
                ..settings_for(&provider.base_url(OPENAI_PATH))
            };
            let chat = settings_for(&provider.base_url(OPENAI_PATH));
            let anthropic = settings_for(&provider.base_url(ANTHROPIC_PATH));
            let cases = [
                (
                    "no model name",
                    &unnamed_model,
                    vec![message("user", "Hello")],
                ),
                ("no messages", &chat, Vec::new()),
                (
                    "more messages than the limit",
                    &chat,
                    vec![message("user", "Next"); AI_MAX_CONVERSATION_MESSAGES + 1],
                ),
                (
                    "only system messages for Anthropic",
                    &anthropic,
                    vec![message("system", "Be brief.")],
                ),
            ];

            for (name, settings, messages) in cases {
                let result =
                    infer_with(settings, conversation(messages, Vec::new()), API_KEY).await;

                assert!(result.is_err(), "{name}");
                assert!(!provider.was_contacted(), "{name}");
            }
        }

        #[tokio::test]
        async fn accepts_a_conversation_at_the_message_limit() {
            let provider = spawn_provider(OPENAI_PATH, 200, OPENAI_REPLY).await;
            let messages = vec![message("user", "Next"); AI_MAX_CONVERSATION_MESSAGES];

            let result = infer_with(
                &settings_for(&provider.base_url),
                conversation(messages, Vec::new()),
                API_KEY,
            )
            .await;

            assert!(result.is_ok());
        }

        #[tokio::test]
        async fn stops_when_cancelled() {
            // The listener accepts connections but never answers.
            let listener = TcpListener::bind("127.0.0.1:0")
                .await
                .expect("bind test provider");
            let base_url = format!("http://{}/v1", listener.local_addr().unwrap());
            let cancellation = CancellationToken::new();
            cancellation.cancel();

            let result = infer(
                &settings_for(&base_url),
                conversation(vec![message("user", "Hello")], Vec::new()),
                API_KEY.into(),
                cancellation,
            )
            .await;

            assert!(result.is_err());
        }
    }

    mod openai_chat {
        use super::*;

        #[tokio::test]
        async fn posts_to_chat_completions_with_a_bearer_key() {
            let provider = spawn_provider(OPENAI_PATH, 200, OPENAI_REPLY).await;
            let settings = settings_for(&provider.base_url);

            infer_with(
                &settings,
                conversation(vec![message("user", "Hello")], Vec::new()),
                API_KEY,
            )
            .await
            .unwrap();

            let request = provider.request().await;
            assert_eq!(request.uri(), "/v1/chat/completions");
            assert_eq!(
                request.headers()["authorization"],
                format!("Bearer {API_KEY}")
            );
        }

        #[tokio::test]
        async fn sends_no_credentials_when_no_key_is_saved() {
            let provider = spawn_provider(OPENAI_PATH, 200, OPENAI_REPLY).await;
            let settings = SettingsState {
                ai_api_key_origin: String::new(),
                ..settings_for(&provider.base_url)
            };

            infer_with(
                &settings,
                conversation(vec![message("user", "Hello")], Vec::new()),
                "",
            )
            .await
            .unwrap();

            assert!(!provider
                .request()
                .await
                .headers()
                .contains_key("authorization"));
        }

        #[tokio::test]
        async fn sends_tool_messages_with_provider_wire_names() {
            let messages = vec![
                message("user", "Find login requests"),
                assistant_calling(vec![tool_call(
                    "call_1",
                    "history_search",
                    r#"{"query":"login"}"#,
                )]),
                tool_result("call_1", "[]"),
            ];

            let body = sent_body(OPENAI_PATH, messages, Vec::new()).await;

            assert_eq!(body["messages"][1]["tool_calls"][0]["id"], "call_1");
            assert_eq!(body["messages"][2]["tool_call_id"], "call_1");
        }

        #[tokio::test]
        async fn sends_tool_definitions_with_automatic_tool_choice() {
            let body = sent_body(
                OPENAI_PATH,
                vec![message("user", "Find login requests")],
                vec![history_search_tool()],
            )
            .await;

            assert_eq!(body["tools"][0]["function"]["name"], "history_search");
            assert_eq!(body["tool_choice"], "auto");
        }

        #[tokio::test]
        async fn omits_tool_fields_when_no_tools_are_defined() {
            let body = sent_body(OPENAI_PATH, vec![message("user", "Hello")], Vec::new()).await;

            assert!(body.get("tools").is_none());
            assert!(body.get("tool_choice").is_none());
        }

        #[tokio::test]
        async fn returns_the_first_choice_and_token_usage() {
            let reply = r#"{
                "choices": [
                    {"message": {"role": "assistant", "content": "Two requests matched."}, "finish_reason": "stop"},
                    {"message": {"role": "assistant", "content": "Ignored alternative."}, "finish_reason": "stop"}
                ],
                "usage": {"prompt_tokens": 120, "completion_tokens": 8, "total_tokens": 128}
            }"#;

            let response = infer_reply(OPENAI_PATH, 200, reply).await.unwrap();

            assert_eq!(
                response.message.content.as_deref(),
                Some("Two requests matched.")
            );
            assert_eq!(response.finish_reason.as_deref(), Some("stop"));
            assert_eq!(
                response.usage.and_then(|usage| usage.total_tokens),
                Some(128)
            );
        }

        #[tokio::test]
        async fn reads_tool_calls_from_the_reply() {
            let reply = r#"{"choices": [{
                "message": {
                    "role": "assistant",
                    "content": null,
                    "tool_calls": [{"id": "call_1", "type": "function", "function": {"name": "history_search", "arguments": "{\"query\":\"login\"}"}}]
                },
                "finish_reason": "tool_calls"
            }]}"#;

            let response = infer_reply(OPENAI_PATH, 200, reply).await.unwrap();

            let calls = response.message.tool_calls.expect("tool calls");
            assert_eq!(calls[0].function.name, "history_search");
            assert_eq!(calls[0].function.arguments, r#"{"query":"login"}"#);
        }

        #[tokio::test]
        async fn rejects_replies_without_a_usable_choice() {
            let cases = [
                ("no choices", r#"{"choices": []}"#),
                ("a body that is not JSON", "<html>Bad Gateway</html>"),
            ];

            for (name, reply) in cases {
                assert!(
                    infer_reply(OPENAI_PATH, 200, reply).await.is_err(),
                    "{name}"
                );
            }
        }

        #[tokio::test]
        async fn reports_the_provider_status_and_message_when_rejected() {
            let reply = r#"{"error": {"message": "Incorrect API key provided"}}"#;

            let error = infer_reply(OPENAI_PATH, 401, reply)
                .await
                .unwrap_err()
                .to_string();

            assert!(error.contains("401"), "{error}");
            assert!(error.contains("Incorrect API key provided"), "{error}");
        }
    }

    mod anthropic_messages {
        use super::*;

        #[tokio::test]
        async fn posts_to_messages_with_an_api_key_header() {
            let provider = spawn_provider(ANTHROPIC_PATH, 200, ANTHROPIC_REPLY).await;
            let settings = settings_for(&provider.base_url);

            infer_with(
                &settings,
                conversation(vec![message("user", "Hello")], Vec::new()),
                API_KEY,
            )
            .await
            .unwrap();

            let request = provider.request().await;
            assert_eq!(request.uri(), "/anthropic/v1/messages");
            assert_eq!(request.headers()["x-api-key"], API_KEY);
            assert!(request.headers().contains_key("anthropic-version"));
            assert!(!request.headers().contains_key("authorization"));
        }

        #[tokio::test]
        async fn moves_system_messages_into_the_system_field() {
            let messages = vec![
                message("system", "You are a security assistant."),
                message("system", "Answer briefly."),
                message("user", "Hello"),
            ];

            let body = sent_body(ANTHROPIC_PATH, messages, Vec::new()).await;

            assert_eq!(
                body["system"],
                "You are a security assistant.\n\nAnswer briefly."
            );
            assert_eq!(body["messages"].as_array().unwrap().len(), 1);
        }

        #[tokio::test]
        async fn sends_tool_calls_and_results_as_content_blocks() {
            let messages = vec![
                message("user", "Compare the two logins"),
                assistant_calling(vec![
                    tool_call("toolu_1", "history_read", r#"{"id":"a"}"#),
                    tool_call("toolu_2", "history_read", r#"{"id":"b"}"#),
                ]),
                tool_result("toolu_1", "first"),
                tool_result("toolu_2", "second"),
            ];

            let body = sent_body(ANTHROPIC_PATH, messages, Vec::new()).await;

            let tool_use = &body["messages"][1]["content"][0];
            assert_eq!(tool_use["type"], "tool_use");
            assert_eq!(tool_use["input"], json!({ "id": "a" }));
            let results = &body["messages"][2];
            assert_eq!(results["role"], "user");
            assert_eq!(results["content"][0]["tool_use_id"], "toolu_1");
            assert_eq!(results["content"][1]["tool_use_id"], "toolu_2");
        }

        #[tokio::test]
        async fn wraps_tool_arguments_that_are_not_a_json_object() {
            let cases = [
                ("empty arguments", "", json!({})),
                (
                    "a JSON array",
                    r#"["a","b"]"#,
                    json!({ "value": ["a", "b"] }),
                ),
                (
                    "text that is not JSON",
                    "query=login",
                    json!({ "arguments": "query=login" }),
                ),
            ];

            for (name, arguments, expected) in cases {
                let messages = vec![
                    message("user", "Search"),
                    assistant_calling(vec![tool_call("toolu_1", "history_search", arguments)]),
                ];

                let body = sent_body(ANTHROPIC_PATH, messages, Vec::new()).await;

                assert_eq!(
                    body["messages"][1]["content"][0]["input"], expected,
                    "{name}"
                );
            }
        }

        #[tokio::test]
        async fn starts_the_conversation_with_a_user_turn() {
            let messages = vec![message("assistant", "Ready when you are.")];

            let body = sent_body(ANTHROPIC_PATH, messages, Vec::new()).await;

            assert_eq!(body["messages"][0]["role"], "user");
        }

        #[tokio::test]
        async fn sends_tool_definitions_as_input_schemas() {
            let tool = history_search_tool();

            let body = sent_body(
                ANTHROPIC_PATH,
                vec![message("user", "Search")],
                vec![tool.clone()],
            )
            .await;

            assert_eq!(body["tools"][0]["name"], "history_search");
            assert_eq!(body["tools"][0]["input_schema"], tool.function.parameters);
            assert_eq!(body["tool_choice"], json!({ "type": "auto" }));
        }

        #[tokio::test]
        async fn maps_text_tool_use_and_usage_to_the_chat_format() {
            let reply = r#"{
                "content": [
                    {"type": "text", "text": "Searching "},
                    {"type": "text", "text": "history."},
                    {"type": "tool_use", "id": "toolu_1", "name": "history_search", "input": {"query": "login"}}
                ],
                "stop_reason": "tool_use",
                "usage": {"input_tokens": 120, "output_tokens": 8}
            }"#;

            let response = infer_reply(ANTHROPIC_PATH, 200, reply).await.unwrap();

            assert_eq!(
                response.message.content.as_deref(),
                Some("Searching history.")
            );
            let calls = response.message.tool_calls.expect("tool calls");
            assert_eq!(calls[0].id, "toolu_1");
            assert_eq!(calls[0].function.arguments, r#"{"query":"login"}"#);
            assert_eq!(
                response.usage.and_then(|usage| usage.total_tokens),
                Some(128)
            );
        }

        #[tokio::test]
        async fn maps_stop_reasons_to_chat_finish_reasons() {
            let cases = [
                ("end_turn", "stop"),
                ("stop_sequence", "stop"),
                ("tool_use", "tool_calls"),
                ("max_tokens", "length"),
                ("refusal", "refusal"),
            ];

            for (stop_reason, expected) in cases {
                let reply = format!(r#"{{"content": [], "stop_reason": "{stop_reason}"}}"#);

                let response = infer_reply(ANTHROPIC_PATH, 200, &reply).await.unwrap();

                assert_eq!(
                    response.finish_reason.as_deref(),
                    Some(expected),
                    "{stop_reason}"
                );
            }
        }
    }
}
