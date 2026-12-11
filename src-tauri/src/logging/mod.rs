use std::{
    collections::VecDeque,
    fmt,
    sync::{Arc, Mutex},
    time::Instant,
};

use chrono::Utc;
use http::{HeaderMap, Request, Response};
use tracing::{field::Visit, Event as TracingEvent, Subscriber};
use tracing_subscriber::{layer::Context, registry::LookupSpan, Layer};

use crate::event_bus::{Event, EventBus, LogEvent};

pub const DEFAULT_LOG_DISPLAY_LIMIT: usize = 50;
pub const MAX_LOG_DISPLAY_LIMIT: usize = 200;

#[derive(Clone)]
pub struct LogStore {
    entries: Arc<Mutex<VecDeque<LogEvent>>>,
    event_bus: Arc<Mutex<Option<EventBus>>>,
    capacity: usize,
}

impl LogStore {
    pub fn new(capacity: usize) -> Self {
        Self {
            entries: Arc::new(Mutex::new(VecDeque::with_capacity(capacity))),
            event_bus: Arc::new(Mutex::new(None)),
            capacity,
        }
    }

    pub fn connect(&self, event_bus: EventBus) {
        *self
            .event_bus
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(event_bus);
    }

    pub fn record(&self, level: &str, module: &str, message: String) {
        let entry = LogEvent {
            level: level.to_ascii_lowercase(),
            module: module.to_string(),
            message,
            timestamp: Utc::now().to_rfc3339(),
        };
        {
            let mut entries = self
                .entries
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            entries.push_back(entry.clone());
            while entries.len() > self.capacity {
                entries.pop_front();
            }
        }
        if let Some(event_bus) = self
            .event_bus
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
        {
            event_bus.publish(Event::Log(entry));
        }
    }

    pub fn entries(&self, limit: usize) -> Vec<LogEvent> {
        let entries = self
            .entries
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let start = entries.len().saturating_sub(limit.min(self.capacity));
        entries.iter().skip(start).cloned().collect()
    }

    pub fn clear(&self) {
        self.entries
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clear();
    }
}

impl Default for LogStore {
    fn default() -> Self {
        Self::new(2_000)
    }
}

pub struct OperationGuard {
    operation: String,
    started: Instant,
}

impl OperationGuard {
    pub fn new(operation: impl Into<String>) -> Self {
        let operation = operation.into();
        tracing::debug!(
            target: "witness_lib::operation",
            operation = %operation,
            phase = "started",
            "operation started"
        );
        Self {
            operation,
            started: Instant::now(),
        }
    }
}

impl Drop for OperationGuard {
    fn drop(&mut self) {
        tracing::debug!(
            target: "witness_lib::operation",
            operation = %self.operation,
            phase = "finished",
            duration_ms = self.started.elapsed().as_millis() as u64,
            "operation finished"
        );
    }
}

pub fn safe_url(value: &str) -> String {
    let (without_fragment, has_fragment) = match value.split_once('#') {
        Some((prefix, _)) => (prefix, true),
        None => (value, false),
    };
    let (without_query, has_query) = match without_fragment.split_once('?') {
        Some((prefix, _)) => (prefix, true),
        None => (without_fragment, false),
    };

    let without_credentials = if let Some(scheme_end) = without_query.find("://") {
        let authority_start = scheme_end + 3;
        let authority_end = without_query[authority_start..]
            .find('/')
            .map(|offset| authority_start + offset)
            .unwrap_or(without_query.len());
        let authority = &without_query[authority_start..authority_end];
        let authority = authority
            .rsplit_once('@')
            .map_or(authority, |(_, host)| host);
        format!(
            "{}{}{}",
            &without_query[..authority_start],
            authority,
            &without_query[authority_end..]
        )
    } else {
        without_query.to_string()
    };

    format!(
        "{}{}{}",
        without_credentials,
        if has_query { "?[redacted]" } else { "" },
        if has_fragment { "#[redacted]" } else { "" }
    )
}

pub fn safe_authority(value: &str) -> String {
    value
        .rsplit_once('@')
        .map_or(value, |(_, host)| host)
        .to_string()
}

pub fn header_names(headers: &HeaderMap) -> String {
    let mut names = headers
        .keys()
        .map(|name| name.as_str().to_string())
        .collect::<Vec<_>>();
    names.sort_unstable();
    names.dedup();
    names.join(",")
}

pub fn request_metadata(request: &Request<Vec<u8>>) -> (String, String, usize, usize) {
    let target = safe_url(request.uri().to_string().as_str());
    (
        request.method().to_string(),
        target,
        request.headers().len(),
        request.body().len(),
    )
}

pub fn response_metadata(response: &Response<Vec<u8>>) -> (u16, usize, usize) {
    (
        response.status().as_u16(),
        response.headers().len(),
        response.body().len(),
    )
}

pub struct LogLayer {
    store: LogStore,
}

impl LogLayer {
    pub fn new(store: LogStore) -> Self {
        Self { store }
    }
}

impl<S> Layer<S> for LogLayer
where
    S: Subscriber + for<'lookup> LookupSpan<'lookup>,
{
    fn on_event(&self, event: &TracingEvent<'_>, _context: Context<'_, S>) {
        let metadata = event.metadata();
        let mut visitor = MessageVisitor::default();
        event.record(&mut visitor);
        self.store.record(
            metadata.level().as_str(),
            metadata.target(),
            visitor.finish(),
        );
    }
}

#[derive(Default)]
struct MessageVisitor {
    message: Option<String>,
    fields: Vec<String>,
}

impl MessageVisitor {
    fn finish(self) -> String {
        let message = self.message.unwrap_or_else(|| "event".into());
        if self.fields.is_empty() {
            message
        } else {
            format!("{message} ({})", self.fields.join(", "))
        }
    }
}

impl Visit for MessageVisitor {
    fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn fmt::Debug) {
        let value = format!("{value:?}");
        if field.name() == "message" {
            self.message = Some(truncate(value.trim_matches('"')));
        } else {
            self.fields.push(format!(
                "{}={}",
                field.name(),
                sanitize_field(field.name(), &value)
            ));
        }
    }
}

fn sanitize_field(name: &str, value: &str) -> String {
    if is_sensitive_field_name(name) {
        "[redacted]".into()
    } else {
        truncate(value)
    }
}

fn is_sensitive_field_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "authorization"
            | "proxy-authorization"
            | "cookie"
            | "set-cookie"
            | "x-api-key"
            | "api-key"
            | "credential"
            | "password"
            | "secret"
            | "token"
            | "raw"
            | "key"
    ) || lower.ends_with("-key")
        || lower.ends_with("-token")
        || lower.ends_with("-secret")
}

fn truncate(value: &str) -> String {
    const MAX_LOG_VALUE: usize = 512;
    if value.len() <= MAX_LOG_VALUE {
        return value.to_string();
    }
    let end = value
        .char_indices()
        .find(|(index, _)| *index >= MAX_LOG_VALUE)
        .map(|(index, _)| index)
        .unwrap_or(value.len());
    format!("{}…[truncated]", &value[..end])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event_bus::EventCategory;
    use tracing_subscriber::layer::SubscriberExt;

    fn messages(entries: &[LogEvent]) -> Vec<&str> {
        entries.iter().map(|entry| entry.message.as_str()).collect()
    }

    mod log_store {
        use super::*;

        #[test]
        fn keeps_only_the_newest_entries_up_to_its_capacity() {
            let store = LogStore::new(2);
            store.record("INFO", "witness_lib::proxy", "proxy started".into());
            store.record("INFO", "witness_lib::proxy", "client connected".into());
            store.record("INFO", "witness_lib::proxy", "client disconnected".into());

            let entries = store.entries(MAX_LOG_DISPLAY_LIMIT);

            assert_eq!(
                messages(&entries),
                ["client connected", "client disconnected"]
            );
        }

        #[test]
        fn returns_the_newest_entries_up_to_the_requested_limit() {
            let store = LogStore::default();
            store.record("INFO", "witness_lib::proxy", "proxy started".into());
            store.record("INFO", "witness_lib::proxy", "client connected".into());

            let entries = store.entries(1);

            assert_eq!(messages(&entries), ["client connected"]);
        }

        #[test]
        fn stores_the_level_in_lowercase() {
            let store = LogStore::default();

            store.record("WARN", "witness_lib::proxy", "upstream timed out".into());

            assert_eq!(store.entries(1)[0].level, "warn");
        }

        #[test]
        fn clear_removes_every_entry() {
            let store = LogStore::default();
            store.record("INFO", "witness_lib::proxy", "proxy started".into());

            store.clear();

            assert!(store.entries(MAX_LOG_DISPLAY_LIMIT).is_empty());
        }

        #[tokio::test]
        async fn publishes_each_entry_to_the_connected_event_bus() {
            let store = LogStore::default();
            let bus = EventBus::new(8);
            let mut events = bus.subscribe(Some(EventCategory::Log));
            store.connect(bus);

            store.record("INFO", "witness_lib::proxy", "proxy started".into());

            let event = events.recv().await.unwrap();
            assert!(matches!(event, Event::Log(entry) if entry.message == "proxy started"));
        }

        #[test]
        fn keeps_recording_after_a_thread_panicked_while_holding_it() {
            let store = LogStore::default();
            let entries = Arc::clone(&store.entries);
            std::thread::spawn(move || {
                let _held = entries.lock().unwrap();
                panic!("poison the log store");
            })
            .join()
            .unwrap_err();

            store.record("ERROR", "witness_lib::proxy", "proxy stopped".into());

            assert_eq!(messages(&store.entries(1)), ["proxy stopped"]);
        }
    }

    mod log_layer {
        use super::*;

        fn capture(emit: impl FnOnce()) -> String {
            let store = LogStore::default();
            let subscriber = tracing_subscriber::registry().with(LogLayer::new(store.clone()));
            tracing::subscriber::with_default(subscriber, emit);
            store.entries(1).remove(0).message
        }

        #[test]
        fn records_the_message_followed_by_its_fields() {
            let message = capture(|| tracing::info!(port = 8080, "proxy started"));

            assert_eq!(message, "proxy started (port=8080)");
        }

        #[test]
        fn redacts_fields_named_after_credentials() {
            const SECRET: &str = "credential-value";

            let message = capture(|| {
                tracing::info!(
                    authorization = SECRET,
                    cookie = SECRET,
                    password = SECRET,
                    token = SECRET,
                    "x-api-key" = SECRET,
                    "session-token" = SECRET,
                    "client-secret" = SECRET,
                    "request sent"
                )
            });

            assert!(!message.contains(SECRET), "{message}");
            assert!(message.contains("authorization=[redacted]"), "{message}");
        }

        #[test]
        fn keeps_fields_whose_names_only_contain_a_credential_word() {
            let message = capture(|| tracing::info!(token_count = 1200, "inference finished"));

            assert_eq!(message, "inference finished (token_count=1200)");
        }

        #[test]
        fn truncates_long_values_without_splitting_a_character() {
            let long_value = "é".repeat(400);

            let message = capture(|| tracing::info!(body = %long_value, "response received"));

            assert!(message.ends_with("…[truncated])"), "{message}");
        }
    }

    mod safe_url {
        use super::*;

        #[test]
        fn removes_secrets_from_a_url() {
            let cases = [
                (
                    "credentials",
                    "https://user:password@example.com/login",
                    "https://example.com/login",
                ),
                (
                    "credentials without a path",
                    "https://user:password@example.com",
                    "https://example.com",
                ),
                (
                    "query",
                    "https://api.example.com/v1/accounts?api_key=abc123",
                    "https://api.example.com/v1/accounts?[redacted]",
                ),
                (
                    "fragment",
                    "https://example.com/callback#access_token=abc123",
                    "https://example.com/callback#[redacted]",
                ),
                (
                    "nothing sensitive",
                    "https://api.example.com/v1/accounts",
                    "https://api.example.com/v1/accounts",
                ),
                (
                    "@ in the path",
                    "https://example.com/users/@me",
                    "https://example.com/users/@me",
                ),
            ];

            for (name, url, expected) in cases {
                assert_eq!(safe_url(url), expected, "{name}");
            }
        }
    }

    mod safe_authority {
        use super::*;

        #[test]
        fn removes_credentials_from_an_authority() {
            assert_eq!(
                safe_authority("user:password@proxy.example.com:3128"),
                "proxy.example.com:3128"
            );
        }
    }

    mod header_names {
        use super::*;

        #[test]
        fn lists_each_name_once_in_sorted_order_without_values() {
            let mut headers = HeaderMap::new();
            headers.append("set-cookie", "session=abc123".parse().unwrap());
            headers.append("set-cookie", "theme=dark".parse().unwrap());
            headers.append("authorization", "Bearer access-token".parse().unwrap());
            headers.append("accept", "application/json".parse().unwrap());

            assert_eq!(header_names(&headers), "accept,authorization,set-cookie");
        }
    }

    mod request_metadata {
        use super::*;

        #[test]
        fn summarizes_a_request_without_its_query() {
            let body = br#"{"user":"analyst"}"#;
            let request = Request::builder()
                .method("POST")
                .uri("https://api.example.com/v1/login?next=/admin")
                .header("content-type", "application/json")
                .body(body.to_vec())
                .unwrap();

            let summary = request_metadata(&request);

            assert_eq!(
                summary,
                (
                    "POST".to_owned(),
                    "https://api.example.com/v1/login?[redacted]".to_owned(),
                    1,
                    body.len()
                )
            );
        }
    }
}
