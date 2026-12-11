use std::sync::atomic::{AtomicUsize, Ordering};

use serde::{Deserialize, Serialize};
use tokio_util::sync::CancellationToken;

use crate::{
    database::split_http_message,
    database::{BodyKind, RequestMeta, ResponseMeta},
    error::{Result, WitnessError},
    event_bus::{Event, ForwardEvent, HistoryEvent},
    http::{parse_request, parse_response},
    logging,
    slices::{matches_clauses, SliceSubject},
    state::AppState,
    worker::{check_cancelled, Task},
};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HistoryEntry {
    pub sequence: u64,
    pub id: String,
    pub url: String,
    pub method: String,
    pub host: String,
    pub path: String,
    pub status: u16,
    pub length: usize,
    pub mime_type: String,
    pub duration_ms: u64,
    pub timestamp: String,
    pub scoped: bool,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub match_snippet: Option<String>,
}

const PRUNE_EVERY: usize = 50;
static PERSISTED_SINCE_START: AtomicUsize = AtomicUsize::new(0);

pub fn start_history_recorder(state: AppState) {
    if state.history_recorder_started.swap(true, Ordering::SeqCst) {
        tracing::debug!(
            target: "witness_lib::history",
            phase = "recorder_already_started",
            "history recorder start request ignored"
        );
        return;
    }
    tracing::info!(
        target: "witness_lib::history",
        phase = "recorder_started",
        "history recorder started"
    );
    let Some(mut receiver) = state.event_bus.take_forward_receiver() else {
        return;
    };
    tauri::async_runtime::spawn(async move {
        while let Some(forward) = receiver.recv().await {
            if let Err(error) = record_forward_event(&state, forward).await {
                tracing::error!(%error, "failed to record proxy history");
            }
        }
    });
}

async fn record_forward_event(state: &AppState, forward: ForwardEvent) -> Result<()> {
    let _operation = logging::OperationGuard::new("history.record_forward_event");
    if forward.project_generation != state.project_generation.load(Ordering::Acquire) {
        tracing::debug!(
            target: "witness_lib::history",
            request_id = %forward.id,
            event_generation = forward.project_generation,
            current_generation = state.project_generation.load(Ordering::Acquire),
            "discarding a forward event from a previous project generation"
        );
        return Ok(());
    }
    let request_id = forward.id.clone();
    tracing::info!(
        target: "witness_lib::history",
        phase = "forward_event_received",
        request_id = %request_id,
        method = %forward.method,
        url = %logging::safe_url(forward.url.as_str()),
        host = %forward.host,
        status = forward.status,
        request_bytes = forward.request.len(),
        response_bytes = forward.response.len(),
        duration_ms = forward.duration_ms,
        "forward event received for history persistence"
    );
    let response_id = uuid::Uuid::new_v4().to_string();
    let (request_headers, request_body) = split_http_message(&forward.request);
    let (response_headers, response_body) = split_http_message(&forward.response);
    let (request_path, response_path) = {
        let database = state.database.lock().await;
        let Some(database) = database.as_ref() else {
            return Ok(());
        };
        (
            database.body_store().path(BodyKind::Request, &request_id),
            database.body_store().path(BodyKind::Response, &response_id),
        )
    };

    let request_write = state
        .task_queue
        .enqueue(
            Task::SaveResponse {
                path: request_path.clone(),
                body: request_body.to_vec(),
            },
            CancellationToken::new(),
        )
        .await?;
    let response_write = state
        .task_queue
        .enqueue(
            Task::SaveResponse {
                path: response_path.clone(),
                body: response_body.to_vec(),
            },
            CancellationToken::new(),
        )
        .await?;
    request_write
        .await
        .map_err(|_| WitnessError::Other(anyhow::anyhow!("request body worker stopped")))??;
    response_write
        .await
        .map_err(|_| WitnessError::Other(anyhow::anyhow!("response body worker stopped")))??;
    tracing::debug!(
        target: "witness_lib::history",
        phase = "body_files_persisted",
        request_id = %request_id,
        request_body_bytes = request_body.len(),
        response_body_bytes = response_body.len(),
        "history request and response bodies persisted"
    );

    let parsed_request = parse_request(&forward.request)?
        .ok_or_else(|| WitnessError::InvalidHttp("captured request is incomplete".into()))?;
    let parsed_response = parse_response(&forward.response)?
        .ok_or_else(|| WitnessError::InvalidHttp("captured response is incomplete".into()))?;
    let request = parsed_request.0;
    let response = parsed_response.0;
    let path = request
        .uri()
        .path_and_query()
        .map(|value| value.as_str())
        .unwrap_or("/")
        .to_string();
    let mime_type = response
        .headers()
        .get("content-type")
        .and_then(|value| value.to_str().ok())
        .unwrap_or("application/octet-stream")
        .split(';')
        .next()
        .unwrap_or("application/octet-stream")
        .to_string();
    let timestamp = chrono::Utc::now().to_rfc3339();
    let scoped = state.scope.is_in_scope(&forward.host).await;
    let slice_ids = {
        let database = state.database.lock().await;
        let Some(database) = database.as_ref() else {
            return Ok(());
        };
        database.running_slices()?
    };
    let subject = SliceSubject {
        host: &forward.host,
        method: &forward.method,
        status: forward.status,
        request: &forward.request,
        response: &forward.response,
        request_headers: request.headers(),
        response_headers: response.headers(),
    };
    let slice_ids: Vec<String> = slice_ids
        .into_iter()
        .filter(|slice| matches_clauses(&slice.clauses, &subject))
        .map(|slice| slice.id)
        .collect();
    let entry = HistoryEntry {
        sequence: 0,
        id: request_id.clone(),
        url: forward.url.clone(),
        method: forward.method.clone(),
        host: forward.host.clone(),
        path: path.clone(),
        status: forward.status,
        length: response_body.len(),
        mime_type: mime_type.clone(),
        duration_ms: forward.duration_ms,
        timestamp: timestamp.clone(),
        scoped,
        tags: Vec::new(),
        match_snippet: None,
    };
    let request_meta = RequestMeta {
        id: request_id.clone(),
        url: forward.url,
        method: forward.method,
        host: forward.host,
        path,
        ip: forward.ip,
        timestamp,
        headers: request_headers.to_vec(),
        body_path: request_path,
        scoped,
    };
    let response_meta = ResponseMeta {
        id: response_id,
        request_id: request_id.clone(),
        status: forward.status,
        mime_type,
        duration_ms: forward.duration_ms,
        size: response_body.len(),
        headers: response_headers.to_vec(),
        body_path: response_path,
    };
    {
        let _save_guard = state.project_save_lock.lock().await;
        let pruned = {
            let mut database = state.database.lock().await;
            let database = database
                .as_mut()
                .ok_or_else(|| WitnessError::Project("no project is open".into()))?;
            database.insert_exchange_tagged(&request_meta, &response_meta, &slice_ids)?;
            if PERSISTED_SINCE_START
                .fetch_add(1, Ordering::Relaxed)
                .is_multiple_of(PRUNE_EVERY)
            {
                database.prune_history(state.settings.read().await.history_limit.max(100))
            } else {
                Ok(0)
            }
        };
        state.project.write().await.mark_dirty();
        pruned?;
    }
    tracing::info!(
        target: "witness_lib::history",
        phase = "entry_persisted",
        id = %request_id,
        host = %entry.host,
        status = entry.status,
        response_body_bytes = entry.length,
        scoped = entry.scoped,
        "history entry persisted"
    );
    state
        .event_bus
        .publish(Event::History(HistoryEvent::NewEntry { id: request_id }));
    Ok(())
}

#[derive(Default)]
pub struct SearchEngine;

impl SearchEngine {
    pub async fn search(
        &self,
        query: &str,
        values: &[String],
        cancellation: &CancellationToken,
    ) -> Result<Vec<usize>> {
        let query = query.to_ascii_lowercase();
        let mut matches = Vec::new();
        for (index, value) in values.iter().enumerate() {
            check_cancelled(cancellation)?;
            if value.to_ascii_lowercase().contains(&query) {
                matches.push(index);
            }
            tokio::task::yield_now().await;
        }
        Ok(matches)
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use tempfile::TempDir;

    use super::*;
    use crate::{
        database::HistoryDetail,
        event_bus::EventCategory,
        scope::{ScopeEntry, ScopeSnapshot},
        slices::{HostMode, SliceClause, SlicePredicate},
        test_support::temp_database,
    };

    const RESPONSE_BODY: &[u8] = br#"{"items":[]}"#;

    async fn open_project() -> (TempDir, AppState) {
        let (directory, database) = temp_database();
        let state = AppState::new();
        *state.database.lock().await = Some(database);
        (directory, state)
    }

    fn captured_exchange(id: &str) -> ForwardEvent {
        let response = [
            b"HTTP/1.1 200 OK\r\nContent-Type: application/json; charset=utf-8\r\nContent-Length: 12\r\n\r\n".as_slice(),
            RESPONSE_BODY,
        ]
        .concat();
        ForwardEvent {
            id: id.into(),
            project_generation: 0,
            method: "GET".into(),
            url: "https://api.example.com/v1/orders?page=2".into(),
            host: "api.example.com".into(),
            ip: Some("192.0.2.1".into()),
            request: b"GET /v1/orders?page=2 HTTP/1.1\r\nHost: api.example.com\r\n\r\n".to_vec(),
            response,
            status: 200,
            duration_ms: 42,
        }
    }

    async fn recorded(state: &AppState, id: &str) -> Option<HistoryDetail> {
        state
            .database
            .lock()
            .await
            .as_ref()
            .expect("project is open")
            .get_detail(id)
            .expect("read history entry")
    }

    async fn record(state: &AppState, forward: ForwardEvent) -> HistoryDetail {
        let id = forward.id.clone();
        record_forward_event(state, forward)
            .await
            .expect("record exchange");
        recorded(state, &id).await.expect("exchange was recorded")
    }

    async fn create_host_slice(state: &AppState, name: &str, domain: &str) -> String {
        let clause = SliceClause {
            negated: false,
            predicate: SlicePredicate::Host {
                value: domain.into(),
                mode: HostMode::Domain,
            },
        };
        state
            .database
            .lock()
            .await
            .as_ref()
            .expect("project is open")
            .create_slice(name, vec![clause])
            .expect("create slice")
            .id
    }

    mod record_forward_event {
        use super::*;

        #[tokio::test]
        async fn stores_the_complete_request_and_response() {
            let (_directory, state) = open_project().await;
            let forward = captured_exchange("exchange-1");

            let detail = record(&state, forward.clone()).await;

            assert_eq!(detail.request, forward.request);
            assert_eq!(detail.response, forward.response);
        }

        #[tokio::test]
        async fn records_the_path_with_its_query() {
            let (_directory, state) = open_project().await;

            let detail = record(&state, captured_exchange("exchange-1")).await;

            assert_eq!(detail.entry.path, "/v1/orders?page=2");
        }

        #[tokio::test]
        async fn records_the_media_type_without_parameters() {
            let (_directory, state) = open_project().await;

            let detail = record(&state, captured_exchange("exchange-1")).await;

            assert_eq!(detail.entry.mime_type, "application/json");
        }

        #[tokio::test]
        async fn records_a_response_without_a_content_type_as_octet_stream() {
            let (_directory, state) = open_project().await;
            let forward = ForwardEvent {
                response: b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\n\r\n\x00\x01\x02\x03".to_vec(),
                ..captured_exchange("exchange-1")
            };

            let detail = record(&state, forward).await;

            assert_eq!(detail.entry.mime_type, "application/octet-stream");
        }

        #[tokio::test]
        async fn records_the_length_of_the_response_body() {
            let (_directory, state) = open_project().await;

            let detail = record(&state, captured_exchange("exchange-1")).await;

            assert_eq!(detail.entry.length, RESPONSE_BODY.len());
        }

        #[tokio::test]
        async fn records_whether_the_host_was_in_scope() {
            let (_directory, state) = open_project().await;
            state
                .scope
                .replace(ScopeSnapshot {
                    entries: vec![ScopeEntry {
                        id: 1,
                        pattern: "api.example.com".into(),
                        is_regex: false,
                        include_subdomains: false,
                        is_in_scope: true,
                    }],
                })
                .await;
            let cases = [("api.example.com", true), ("cdn.example.net", false)];

            for (host, expected) in cases {
                let forward = ForwardEvent {
                    host: host.into(),
                    ..captured_exchange(host)
                };

                let detail = record(&state, forward).await;

                assert_eq!(detail.entry.scoped, expected, "{host}");
            }
        }

        #[tokio::test]
        async fn tags_the_exchange_with_a_running_slice_it_matches() {
            let (_directory, state) = open_project().await;
            create_host_slice(&state, "orders-api", "example.com").await;

            let detail = record(&state, captured_exchange("exchange-1")).await;

            assert_eq!(detail.entry.tags, ["orders-api"]);
        }

        #[tokio::test]
        async fn does_not_tag_the_exchange_with_a_slice_it_does_not_match() {
            let (_directory, state) = open_project().await;
            create_host_slice(&state, "partner-api", "example.net").await;

            let detail = record(&state, captured_exchange("exchange-1")).await;

            assert!(detail.entry.tags.is_empty());
        }

        #[tokio::test]
        async fn does_not_tag_the_exchange_with_a_paused_slice() {
            let (_directory, state) = open_project().await;
            let slice_id = create_host_slice(&state, "orders-api", "example.com").await;
            state
                .database
                .lock()
                .await
                .as_ref()
                .unwrap()
                .set_slice_paused(&slice_id, true)
                .unwrap();

            let detail = record(&state, captured_exchange("exchange-1")).await;

            assert!(detail.entry.tags.is_empty());
        }

        #[tokio::test]
        async fn announces_the_new_entry() {
            let (_directory, state) = open_project().await;
            let mut events = state.event_bus.subscribe(Some(EventCategory::History));

            record(&state, captured_exchange("exchange-1")).await;

            let event = events.recv().await.unwrap();
            assert!(matches!(
                event,
                Event::History(HistoryEvent::NewEntry { id }) if id == "exchange-1"
            ));
        }

        #[tokio::test]
        async fn marks_the_project_as_having_unsaved_changes() {
            let (_directory, state) = open_project().await;

            record(&state, captured_exchange("exchange-1")).await;

            assert!(state.project.read().await.dirty);
        }

        #[tokio::test]
        async fn discards_an_exchange_captured_for_a_previous_project() {
            let (_directory, state) = open_project().await;
            state.project_generation.store(1, Ordering::Release);
            let stale = ForwardEvent {
                project_generation: 0,
                ..captured_exchange("exchange-1")
            };

            record_forward_event(&state, stale).await.unwrap();

            assert!(recorded(&state, "exchange-1").await.is_none());
        }

        #[tokio::test]
        async fn ignores_exchanges_while_no_project_is_open() {
            let state = AppState::new();

            let result = record_forward_event(&state, captured_exchange("exchange-1")).await;

            assert!(result.is_ok());
        }

        #[tokio::test]
        async fn rejects_an_incomplete_captured_request() {
            let (_directory, state) = open_project().await;
            let truncated = ForwardEvent {
                request: b"POST /v1/orders HTTP/1.1\r\nHost: api.example.com\r\nContent-Length: 20\r\n\r\n{\"qty\"".to_vec(),
                ..captured_exchange("exchange-1")
            };

            let result = record_forward_event(&state, truncated).await;

            assert!(matches!(result, Err(WitnessError::InvalidHttp(_))));
            assert!(recorded(&state, "exchange-1").await.is_none());
        }
    }

    mod start_history_recorder {
        use super::*;

        /// Upper bound so that a recorder that never records fails the test instead
        /// of hanging it.
        const RECORD_DEADLINE: Duration = Duration::from_secs(10);

        #[tokio::test]
        async fn records_exchanges_published_on_the_event_bus() {
            let (_directory, state) = open_project().await;
            let mut events = state.event_bus.subscribe(Some(EventCategory::History));
            start_history_recorder(state.clone());

            state
                .event_bus
                .publish_forward(captured_exchange("exchange-1"))
                .await;

            tokio::time::timeout(RECORD_DEADLINE, events.recv())
                .await
                .expect("recorder announced the entry")
                .unwrap();
            assert!(recorded(&state, "exchange-1").await.is_some());
        }
    }

    mod search_engine {
        use super::*;

        #[tokio::test]
        async fn returns_the_indices_of_values_containing_the_query_in_any_case() {
            let values = [
                "GET /api/Users".to_string(),
                "GET /static/app.js".to_string(),
                "POST /API/users/7".to_string(),
            ];

            let matches = SearchEngine
                .search("api/users", &values, &CancellationToken::new())
                .await
                .unwrap();

            assert_eq!(matches, [0, 2]);
        }

        #[tokio::test]
        async fn stops_when_cancelled() {
            let cancellation = CancellationToken::new();
            cancellation.cancel();

            let result = SearchEngine
                .search("api", &["GET /api".to_string()], &cancellation)
                .await;

            assert!(matches!(result, Err(WitnessError::Cancelled)));
        }
    }
}
