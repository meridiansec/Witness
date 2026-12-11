use std::{collections::VecDeque, path::PathBuf, sync::Arc};

use serde::{Deserialize, Serialize};
use tokio::sync::{mpsc, oneshot, Semaphore};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::{
    database::{Database, HistoryFilter, HistoryPage, IdentityInjectionDescriptor},
    error::{Result, WitnessError},
    event_bus::{Event, EventBus, RepeaterEvent, WorkerEvent},
    logging,
    repeater::{Repeater, RepeaterRequestStats, RepeaterResponse},
    state::TrafficStats,
};

#[allow(clippy::large_enum_variant)]
#[derive(Debug)]
pub enum Task {
    SaveResponse {
        path: PathBuf,
        body: Vec<u8>,
    },
    SendRepeater {
        request_id: String,
        raw: Vec<u8>,
        tls: bool,
        injection: Option<IdentityInjectionDescriptor>,
        upstream_proxy: Option<crate::state::UpstreamProxyConfig>,
        compression_mode: String,
        timeout: std::time::Duration,
        tls_config: std::sync::Arc<rustls::ClientConfig>,
    },
    QueryHistory {
        project_path: PathBuf,
        filter: HistoryFilter,
        offset: usize,
        limit: usize,
    },
    SaveProject {
        path: PathBuf,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", content = "value", rename_all = "camelCase")]
pub enum TaskResult {
    Saved,
    RepeaterResponse(RepeaterResponse),
    HistoryPage(HistoryPage),
}

pub(crate) struct TaskEnvelope {
    id: String,
    task: Task,
    cancellation: CancellationToken,
    response: oneshot::Sender<Result<TaskResult>>,
}

#[derive(Clone)]
pub struct TaskQueue {
    sender: mpsc::Sender<TaskEnvelope>,
}

impl TaskQueue {
    pub(crate) fn new(capacity: usize) -> (Self, mpsc::Receiver<TaskEnvelope>) {
        let (sender, receiver) = mpsc::channel(capacity);
        (Self { sender }, receiver)
    }

    pub async fn enqueue(
        &self,
        task: Task,
        cancellation: CancellationToken,
    ) -> Result<oneshot::Receiver<Result<TaskResult>>> {
        let (response, receiver) = oneshot::channel();
        let id = Uuid::new_v4().to_string();
        tracing::debug!(
            target: "witness_lib::worker",
            phase = "task_enqueued",
            task_id = %id,
            task = %task_name(&task),
            "worker task enqueued"
        );
        self.sender
            .send(TaskEnvelope {
                id,
                task,
                cancellation,
                response,
            })
            .await
            .map_err(|_| WitnessError::WorkerClosed)?;
        Ok(receiver)
    }
}

pub struct WorkerPool;

const REPEATER_PARALLELISM: usize = 256;
const GENERAL_PENDING: usize = 64;

impl WorkerPool {
    pub(crate) fn spawn(
        worker_count: usize,
        mut receiver: mpsc::Receiver<TaskEnvelope>,
        event_bus: EventBus,
        traffic_stats: TrafficStats,
    ) {
        let general_permits = Arc::new(Semaphore::new(worker_count.max(1)));
        let repeater_permits = Arc::new(Semaphore::new(REPEATER_PARALLELISM));
        tauri::async_runtime::spawn(async move {
            let mut general_q = VecDeque::new();
            let mut repeater_q = VecDeque::new();
            let mut open = true;
            loop {
                if !open && general_q.is_empty() && repeater_q.is_empty() {
                    break;
                }
                let admit = open
                    && general_q.len() < GENERAL_PENDING
                    && repeater_q.len() < REPEATER_PARALLELISM;
                tokio::select! {
                    biased;
                    permit = general_permits.clone().acquire_owned(), if !general_q.is_empty() => {
                        let Ok(permit) = permit else { break };
                        let Some(envelope) = general_q.pop_front() else { continue };
                        launch_task(envelope, permit, event_bus.clone(), traffic_stats.clone());
                    }
                    permit = repeater_permits.clone().acquire_owned(), if !repeater_q.is_empty() => {
                        let Ok(permit) = permit else { break };
                        let Some(envelope) = repeater_q.pop_front() else { continue };
                        launch_task(envelope, permit, event_bus.clone(), traffic_stats.clone());
                    }
                    incoming = receiver.recv(), if admit => {
                        match incoming {
                            Some(envelope) if matches!(envelope.task, Task::SendRepeater { .. }) => {
                                repeater_q.push_back(envelope);
                            }
                            Some(envelope) => general_q.push_back(envelope),
                            None => open = false,
                        }
                    }
                }
            }
        });
    }
}

fn launch_task(
    envelope: TaskEnvelope,
    permit: tokio::sync::OwnedSemaphorePermit,
    event_bus: EventBus,
    traffic_stats: TrafficStats,
) {
    tauri::async_runtime::spawn(async move {
        let _permit = permit;
        let result = execute(&envelope, &event_bus, &traffic_stats).await;
        match &result {
            Ok(_) => tracing::debug!(
                target: "witness_lib::worker",
                phase = "task_result_ready",
                task_id = %envelope.id,
                task = %task_name(&envelope.task),
                "worker task completed"
            ),
            Err(error) => tracing::warn!(
                target: "witness_lib::worker",
                phase = "task_failed",
                task_id = %envelope.id,
                task = %task_name(&envelope.task),
                error = %error,
                "worker task failed"
            ),
        }
        let _ = envelope.response.send(result);
    });
}

async fn execute(
    envelope: &TaskEnvelope,
    bus: &EventBus,
    traffic_stats: &TrafficStats,
) -> Result<TaskResult> {
    let _operation = logging::OperationGuard::new(format!("worker.{}", task_name(&envelope.task)));
    tracing::debug!(
        target: "witness_lib::worker",
        phase = "task_started",
        task_id = %envelope.id,
        task = %task_name(&envelope.task),
        "worker task started"
    );
    check_cancelled(&envelope.cancellation)?;
    publish_progress(bus, &envelope.id, 0, "started");

    let result = match &envelope.task {
        Task::SaveResponse { path, body } => {
            tracing::debug!(
                target: "witness_lib::worker",
                phase = "response_body_write_started",
                task_id = %envelope.id,
                bytes = body.len(),
                "response body file write started"
            );
            tokio::fs::write(path, body).await?;
            tracing::debug!(
                target: "witness_lib::worker",
                phase = "response_body_write_completed",
                task_id = %envelope.id,
                bytes = body.len(),
                "response body file write completed"
            );
            TaskResult::Saved
        }
        Task::SendRepeater {
            request_id,
            raw,
            tls,
            injection,
            upstream_proxy,
            compression_mode,
            timeout,
            tls_config,
        } => {
            tracing::info!(
                target: "witness_lib::worker",
                phase = "repeater_task_started",
                task_id = %envelope.id,
                request_id = %request_id,
                input_bytes = raw.len(),
                tls,
                "repeater worker task started"
            );
            bus.publish(Event::Repeater(RepeaterEvent {
                request_id: request_id.clone(),
                status: "sending".into(),
                raw: None,
                tls: None,
            }));
            match Repeater
                .send_request_with_stats(
                    raw.clone(),
                    *tls,
                    injection.clone(),
                    upstream_proxy.clone(),
                    compression_mode,
                    envelope.cancellation.clone(),
                    RepeaterRequestStats {
                        traffic_stats: Some(traffic_stats),
                        timeout_duration: *timeout,
                        tls_config: Some(tls_config.clone()),
                    },
                )
                .await
            {
                Ok(response) => {
                    tracing::info!(
                        target: "witness_lib::worker",
                        phase = "repeater_task_completed",
                        task_id = %envelope.id,
                        request_id = %request_id,
                        status = response.status,
                        response_bytes = response.size,
                        duration_ms = response.duration_ms,
                        "repeater worker task completed"
                    );
                    bus.publish(Event::Repeater(RepeaterEvent {
                        request_id: request_id.clone(),
                        status: "complete".into(),
                        raw: None,
                        tls: None,
                    }));
                    TaskResult::RepeaterResponse(response)
                }
                Err(error) => {
                    tracing::warn!(
                        target: "witness_lib::worker",
                        phase = "repeater_task_failed",
                        task_id = %envelope.id,
                        request_id = %request_id,
                        error = %error,
                        "repeater worker task failed"
                    );
                    bus.publish(Event::Repeater(RepeaterEvent {
                        request_id: request_id.clone(),
                        status: if error.client_cancelled() {
                            "cancelled"
                        } else {
                            "failed"
                        }
                        .into(),
                        raw: None,
                        tls: None,
                    }));
                    return Err(error);
                }
            }
        }
        Task::QueryHistory {
            project_path,
            filter,
            offset,
            limit,
        } => {
            tracing::debug!(
                target: "witness_lib::worker",
                phase = "history_query_started",
                task_id = %envelope.id,
                offset,
                limit,
                "history query worker task started"
            );
            check_cancelled(&envelope.cancellation)?;
            let (project_path, filter, page_offset, page_limit) =
                (project_path.clone(), filter.clone(), *offset, *limit);
            let page = tokio::task::spawn_blocking(move || {
                let database = Database::open_read(project_path)?;
                database.query_history_page(&filter, page_offset, page_limit)
            })
            .await
            .map_err(anyhow::Error::from)??;
            check_cancelled(&envelope.cancellation)?;
            tracing::debug!(
                target: "witness_lib::worker",
                phase = "history_query_completed",
                task_id = %envelope.id,
                offset,
                limit,
                result_count = page.entries.len(),
                "history query worker task completed"
            );
            TaskResult::HistoryPage(page)
        }
        Task::SaveProject { path } => {
            tracing::debug!(
                target: "witness_lib::worker",
                phase = "project_directory_create_started",
                task_id = %envelope.id,
                "project directory creation worker task started"
            );
            tokio::fs::create_dir_all(path).await?;
            TaskResult::Saved
        }
    };

    publish_progress(bus, &envelope.id, 100, "complete");
    Ok(result)
}

pub fn check_cancelled(token: &CancellationToken) -> Result<()> {
    if token.is_cancelled() {
        Err(WitnessError::Cancelled)
    } else {
        Ok(())
    }
}

fn publish_progress(bus: &EventBus, task_id: &str, progress: u8, message: &str) {
    tracing::debug!(%task_id, progress, %message, "worker task progress");
    bus.publish(Event::Worker(WorkerEvent {
        task_id: task_id.into(),
        progress,
        message: message.into(),
    }));
}

fn task_name(task: &Task) -> &'static str {
    match task {
        Task::SaveResponse { .. } => "save_response",
        Task::SendRepeater { .. } => "send_repeater",
        Task::QueryHistory { .. } => "query_history",
        Task::SaveProject { .. } => "save_project",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        database::{BodyKind, RequestMeta, ResponseMeta},
        event_bus::EventCategory,
        test_support::temp_database,
    };

    fn running_pool() -> (TaskQueue, EventBus) {
        let (queue, receiver) = TaskQueue::new(8);
        let bus = EventBus::new(64);
        WorkerPool::spawn(1, receiver, bus.clone(), TrafficStats::default());
        (queue, bus)
    }

    async fn run(
        queue: &TaskQueue,
        task: Task,
        cancellation: CancellationToken,
    ) -> Result<TaskResult> {
        queue
            .enqueue(task, cancellation)
            .await
            .expect("enqueue task")
            .await
            .expect("worker returns a result")
    }

    fn record_exchange(database: &mut Database) {
        let response_body = br#"{"accounts":[]}"#;
        let body_store = database.body_store();
        let request_path = body_store
            .write_body(BodyKind::Request, "request-1", b"")
            .unwrap();
        let response_path = body_store
            .write_body(BodyKind::Response, "response-1", response_body)
            .unwrap();
        database
            .insert_exchange(
                &RequestMeta {
                    id: "request-1".into(),
                    url: "https://api.example.com/v1/accounts".into(),
                    method: "GET".into(),
                    host: "api.example.com".into(),
                    path: "/v1/accounts".into(),
                    ip: None,
                    timestamp: chrono::Utc::now().to_rfc3339(),
                    headers: b"GET /v1/accounts HTTP/1.1\r\nHost: api.example.com\r\n\r\n".to_vec(),
                    body_path: request_path,
                    scoped: true,
                },
                &ResponseMeta {
                    id: "response-1".into(),
                    request_id: "request-1".into(),
                    status: 200,
                    mime_type: "application/json".into(),
                    duration_ms: 42,
                    size: response_body.len(),
                    headers: b"HTTP/1.1 200 OK\r\n\r\n".to_vec(),
                    body_path: response_path,
                },
            )
            .unwrap();
    }

    mod task_queue {
        use super::*;

        #[tokio::test]
        async fn rejects_tasks_once_the_worker_pool_has_stopped() {
            let (queue, receiver) = TaskQueue::new(8);
            drop(receiver);

            let result = queue
                .enqueue(
                    Task::SaveProject {
                        path: PathBuf::from("/projects/review"),
                    },
                    CancellationToken::new(),
                )
                .await;

            assert!(matches!(result, Err(WitnessError::WorkerClosed)));
        }
    }

    mod worker_pool {
        use super::*;

        #[tokio::test]
        async fn writes_a_response_body_to_its_file() {
            let (queue, _bus) = running_pool();
            let root = tempfile::tempdir().unwrap();
            let path = root.path().join("response-1.bin");
            let body = br#"{"accounts":[]}"#.to_vec();

            let result = run(
                &queue,
                Task::SaveResponse {
                    path: path.clone(),
                    body: body.clone(),
                },
                CancellationToken::new(),
            )
            .await;

            assert!(matches!(result, Ok(TaskResult::Saved)));
            assert_eq!(std::fs::read(&path).unwrap(), body);
        }

        #[tokio::test]
        async fn creates_the_folder_of_a_project_being_saved() {
            let (queue, _bus) = running_pool();
            let root = tempfile::tempdir().unwrap();
            let path = root.path().join("projects/review");

            run(
                &queue,
                Task::SaveProject { path: path.clone() },
                CancellationToken::new(),
            )
            .await
            .unwrap();

            assert!(path.is_dir());
        }

        #[tokio::test]
        async fn returns_a_page_of_history_from_the_project_database() {
            let (queue, _bus) = running_pool();
            let (project, mut database) = temp_database();
            record_exchange(&mut database);
            database.checkpoint().unwrap();

            let result = run(
                &queue,
                Task::QueryHistory {
                    project_path: project.path().to_path_buf(),
                    filter: HistoryFilter::default(),
                    offset: 0,
                    limit: 50,
                },
                CancellationToken::new(),
            )
            .await;

            let Ok(TaskResult::HistoryPage(page)) = result else {
                panic!("expected a history page, got {result:?}");
            };
            let ids: Vec<&str> = page.entries.iter().map(|entry| entry.id.as_str()).collect();
            assert_eq!(ids, ["request-1"]);
        }

        #[tokio::test]
        async fn skips_a_task_cancelled_before_it_starts() {
            let (queue, _bus) = running_pool();
            let root = tempfile::tempdir().unwrap();
            let path = root.path().join("response-1.bin");
            let cancellation = CancellationToken::new();
            cancellation.cancel();

            let result = run(
                &queue,
                Task::SaveResponse {
                    path: path.clone(),
                    body: br#"{"accounts":[]}"#.to_vec(),
                },
                cancellation,
            )
            .await;

            assert!(matches!(result, Err(WitnessError::Cancelled)));
            assert!(!path.exists());
        }

        #[tokio::test]
        async fn returns_the_error_of_a_failed_task() {
            let (queue, _bus) = running_pool();
            let root = tempfile::tempdir().unwrap();

            let result = run(
                &queue,
                Task::SaveResponse {
                    path: root.path().join("missing-folder/response-1.bin"),
                    body: br#"{"accounts":[]}"#.to_vec(),
                },
                CancellationToken::new(),
            )
            .await;

            assert!(matches!(result, Err(WitnessError::Io(_))));
        }

        #[tokio::test]
        async fn reports_progress_when_a_task_starts_and_completes() {
            let (queue, bus) = running_pool();
            let mut events = bus.subscribe(Some(EventCategory::Worker));
            let root = tempfile::tempdir().unwrap();

            run(
                &queue,
                Task::SaveProject {
                    path: root.path().join("review"),
                },
                CancellationToken::new(),
            )
            .await
            .unwrap();

            let mut progress = Vec::new();
            for _ in 0..2 {
                if let Ok(Event::Worker(event)) = events.recv().await {
                    progress.push(event.progress);
                }
            }
            assert_eq!(progress, [0, 100]);
        }
    }
}
