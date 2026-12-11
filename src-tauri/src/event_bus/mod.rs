use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex,
};

use serde::{Deserialize, Serialize};
use tokio::sync::{broadcast, mpsc};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", content = "payload", rename_all = "camelCase")]
pub enum Event {
    Proxy(ProxyEvent),
    History(HistoryEvent),
    Interception(InterceptionEvent),
    Log(LogEvent),
    Project(ProjectEvent),
    Scope(ScopeEvent),
    Forward(ForwardEvent),
    Worker(WorkerEvent),
    Repeater(RepeaterEvent),
    Plugin(PluginEvent),
}

impl Event {
    pub fn category(&self) -> EventCategory {
        match self {
            Self::Proxy(_) => EventCategory::Proxy,
            Self::History(_) => EventCategory::History,
            Self::Interception(_) => EventCategory::Interception,
            Self::Log(_) => EventCategory::Log,
            Self::Project(_) => EventCategory::Project,
            Self::Scope(_) => EventCategory::Scope,
            Self::Forward(_) => EventCategory::Forward,
            Self::Worker(_) => EventCategory::Worker,
            Self::Repeater(_) => EventCategory::Repeater,
            Self::Plugin(_) => EventCategory::Plugin,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EventCategory {
    Proxy,
    History,
    Interception,
    Log,
    Project,
    Scope,
    Forward,
    Worker,
    Repeater,
    Plugin,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum ProxyEvent {
    Started { address: String },
    Stopped,
    Error { message: String },
    ConnectionCount { count: usize },
    TlsStatus { status: String },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum HistoryEvent {
    NewEntry { id: String },
    Deleted { id: String },
    Cleared,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum InterceptionEvent {
    Request {
        id: String,
        #[serde(with = "crate::http::base64_bytes")]
        raw: Vec<u8>,
        url: String,
    },
    Response {
        id: String,
        #[serde(with = "crate::http::base64_bytes")]
        raw: Vec<u8>,
        #[serde(rename = "requestRaw", with = "crate::http::base64_bytes")]
        request_raw: Vec<u8>,
        url: String,
    },
    Resolved {
        id: String,
        action: String,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LogEvent {
    pub level: String,
    pub module: String,
    pub message: String,
    pub timestamp: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum ProjectEvent {
    Created { path: String },
    Opened { path: String },
    Closed,
    Deleted { path: String },
    Saved { path: String },
    SaveFailed { message: String },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum ScopeEvent {
    Changed,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ForwardEvent {
    pub id: String,
    pub project_generation: u64,
    pub method: String,
    pub url: String,
    pub host: String,
    pub ip: Option<String>,
    pub request: Vec<u8>,
    pub response: Vec<u8>,
    pub status: u16,
    pub duration_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkerEvent {
    pub task_id: String,
    pub progress: u8,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RepeaterEvent {
    pub request_id: String,
    pub status: String,
    #[serde(default, with = "crate::http::base64_bytes::option")]
    pub raw: Option<Vec<u8>>,
    pub tls: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginEvent {
    pub plugin_id: String,
    pub name: String,
    pub data: serde_json::Value,
}

#[derive(Clone)]
pub struct EventBus {
    sender: broadcast::Sender<Event>,
    forward_sender: mpsc::Sender<ForwardEvent>,
    forward_receiver: Arc<Mutex<Option<mpsc::Receiver<ForwardEvent>>>>,
    forward_active: Arc<AtomicBool>,
}

impl EventBus {
    const FORWARD_QUEUE_CAPACITY: usize = 256;

    pub fn new(capacity: usize) -> Self {
        let (sender, _) = broadcast::channel(capacity);
        let (forward_sender, forward_receiver) = mpsc::channel(Self::FORWARD_QUEUE_CAPACITY);
        Self {
            sender,
            forward_sender,
            forward_receiver: Arc::new(Mutex::new(Some(forward_receiver))),
            forward_active: Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn publish(&self, event: Event) {
        let _ = self.sender.send(event);
    }

    pub async fn publish_forward(&self, forward: ForwardEvent) {
        if self.forward_active.load(Ordering::Acquire) {
            let _ = self.forward_sender.send(forward.clone()).await;
        }
        let _ = self.sender.send(Event::Forward(forward));
    }

    pub fn take_forward_receiver(&self) -> Option<mpsc::Receiver<ForwardEvent>> {
        let receiver = self
            .forward_receiver
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take();
        if receiver.is_some() {
            self.forward_active.store(true, Ordering::Release);
        }
        receiver
    }

    pub fn subscribe(&self, filter: Option<EventCategory>) -> EventReceiver {
        EventReceiver {
            receiver: self.sender.subscribe(),
            filter,
        }
    }
}

pub struct EventReceiver {
    receiver: broadcast::Receiver<Event>,
    filter: Option<EventCategory>,
}

impl EventReceiver {
    pub async fn recv(&mut self) -> std::result::Result<Event, broadcast::error::RecvError> {
        loop {
            let event = self.receiver.recv().await?;
            if self.filter.is_none_or(|filter| event.category() == filter) {
                return Ok(event);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use tokio::sync::broadcast::error::RecvError;

    fn history_entry(id: &str) -> Event {
        Event::History(HistoryEvent::NewEntry { id: id.into() })
    }

    fn forward(id: &str) -> ForwardEvent {
        ForwardEvent {
            id: id.into(),
            project_generation: 1,
            method: "GET".into(),
            url: "https://example.com/".into(),
            host: "example.com".into(),
            ip: Some("192.0.2.1".into()),
            request: b"GET / HTTP/1.1\r\nHost: example.com\r\n\r\n".to_vec(),
            response: b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n".to_vec(),
            status: 200,
            duration_ms: 12,
        }
    }

    fn entry_id(event: Event) -> String {
        match event {
            Event::History(HistoryEvent::NewEntry { id }) => id,
            other => panic!("expected a new History entry, got {other:?}"),
        }
    }

    mod subscribe {
        use super::*;

        #[tokio::test]
        async fn an_unfiltered_subscriber_receives_every_event_in_publish_order() {
            let bus = EventBus::new(8);
            let mut receiver = bus.subscribe(None);

            bus.publish(Event::Proxy(ProxyEvent::Stopped));
            bus.publish(history_entry("entry-1"));

            assert!(matches!(
                receiver.recv().await,
                Ok(Event::Proxy(ProxyEvent::Stopped))
            ));
            assert_eq!(entry_id(receiver.recv().await.unwrap()), "entry-1");
        }

        #[tokio::test]
        async fn a_filtered_subscriber_skips_events_of_other_categories() {
            let bus = EventBus::new(8);
            let mut receiver = bus.subscribe(Some(EventCategory::History));

            bus.publish(Event::Proxy(ProxyEvent::Stopped));
            bus.publish(Event::Scope(ScopeEvent::Changed));
            bus.publish(history_entry("entry-1"));

            assert_eq!(entry_id(receiver.recv().await.unwrap()), "entry-1");
        }

        #[tokio::test]
        async fn a_subscriber_only_receives_events_published_after_it_subscribed() {
            let bus = EventBus::new(8);
            bus.publish(history_entry("before"));
            let mut receiver = bus.subscribe(None);

            bus.publish(history_entry("after"));

            assert_eq!(entry_id(receiver.recv().await.unwrap()), "after");
        }

        #[tokio::test]
        async fn clones_of_the_bus_publish_to_the_same_subscribers() {
            let bus = EventBus::new(8);
            let mut receiver = bus.subscribe(None);

            bus.clone().publish(history_entry("entry-1"));

            assert_eq!(entry_id(receiver.recv().await.unwrap()), "entry-1");
        }

        #[tokio::test]
        async fn a_subscriber_that_falls_behind_the_capacity_is_told_how_many_events_it_missed() {
            let capacity = 2;
            let bus = EventBus::new(capacity);
            let mut receiver = bus.subscribe(None);

            for id in ["entry-1", "entry-2", "entry-3"] {
                bus.publish(history_entry(id));
            }

            assert!(matches!(receiver.recv().await, Err(RecvError::Lagged(1))));
            assert_eq!(entry_id(receiver.recv().await.unwrap()), "entry-2");
        }
    }

    mod publish_forward {
        use super::*;

        #[tokio::test]
        async fn delivers_to_the_forward_receiver_once_it_has_been_taken() {
            let bus = EventBus::new(8);
            let mut forwards = bus.take_forward_receiver().expect("first take");

            bus.publish_forward(forward("exchange-1")).await;

            assert_eq!(
                forwards.recv().await.map(|event| event.id).as_deref(),
                Some("exchange-1")
            );
        }

        #[tokio::test]
        async fn does_not_queue_events_before_the_forward_receiver_is_taken() {
            let bus = EventBus::new(8);

            bus.publish_forward(forward("exchange-1")).await;
            let mut forwards = bus.take_forward_receiver().expect("first take");

            assert!(forwards.try_recv().is_err());
        }

        #[tokio::test]
        async fn also_broadcasts_the_event_to_forward_subscribers() {
            let bus = EventBus::new(8);
            let mut receiver = bus.subscribe(Some(EventCategory::Forward));

            bus.publish_forward(forward("exchange-1")).await;

            assert!(matches!(
                receiver.recv().await,
                Ok(Event::Forward(event)) if event.id == "exchange-1"
            ));
        }

        #[test]
        fn the_forward_receiver_can_be_taken_only_once() {
            let bus = EventBus::new(8);

            let first = bus.take_forward_receiver();
            let second = bus.clone().take_forward_receiver();

            assert!(first.is_some());
            assert!(second.is_none());
        }
    }

    mod serialization {
        use super::*;

        #[test]
        fn wraps_each_event_in_a_kind_and_payload_envelope() {
            let json = serde_json::to_value(history_entry("entry-1")).unwrap();

            assert_eq!(
                json,
                serde_json::json!({
                    "kind": "history",
                    "payload": { "type": "newEntry", "id": "entry-1" }
                })
            );
        }

        #[test]
        fn encodes_intercepted_messages_as_base64_with_camel_case_keys() {
            let event = Event::Interception(InterceptionEvent::Response {
                id: "interception-1".into(),
                raw: b"HTTP/1.1 200 OK\r\n\r\n".to_vec(),
                request_raw: b"GET / HTTP/1.1\r\n\r\n".to_vec(),
                url: "https://example.com/".into(),
            });

            let payload = &serde_json::to_value(event).unwrap()["payload"];

            assert_eq!(payload["raw"], "SFRUUC8xLjEgMjAwIE9LDQoNCg==");
            assert_eq!(payload["requestRaw"], "R0VUIC8gSFRUUC8xLjENCg0K");
        }

        #[test]
        fn reads_a_repeater_event_without_raw_bytes() {
            let json = serde_json::json!({
                "requestId": "replay-1",
                "status": "sent",
                "tls": true
            });

            let event: RepeaterEvent = serde_json::from_value(json).unwrap();

            assert_eq!(event.raw, None);
        }
    }
}
