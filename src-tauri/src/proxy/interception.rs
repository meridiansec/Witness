use std::time::Instant;
use std::{collections::HashMap, sync::Arc};

use tokio::sync::{oneshot, Mutex};
use uuid::Uuid;

use crate::{
    error::Result,
    event_bus::{Event, EventBus, InterceptionEvent},
    logging,
};

#[derive(Debug, Clone)]
pub enum InterceptionResolution {
    Forward,
    Drop,
    Modify(Vec<u8>),
}

struct InterceptionState {
    enabled: bool,
    pending: HashMap<String, PendingInterception>,
}

struct PendingInterception {
    sender: oneshot::Sender<InterceptionResolution>,
    event: InterceptionEvent,
}

#[derive(Clone)]
pub struct InterceptionManager {
    state: Arc<Mutex<InterceptionState>>,
}

impl Default for InterceptionManager {
    fn default() -> Self {
        Self::new(true)
    }
}

impl InterceptionManager {
    pub fn new(enabled: bool) -> Self {
        Self {
            state: Arc::new(Mutex::new(InterceptionState {
                enabled,
                pending: HashMap::new(),
            })),
        }
    }

    pub async fn intercept_request(
        &self,
        raw: Vec<u8>,
        url: String,
        bus: &EventBus,
    ) -> Result<InterceptionResolution> {
        self.intercept(raw, None, url, bus, true).await
    }

    pub async fn intercept_response(
        &self,
        raw: Vec<u8>,
        request_raw: Vec<u8>,
        url: String,
        bus: &EventBus,
    ) -> Result<InterceptionResolution> {
        self.intercept(raw, Some(request_raw), url, bus, false)
            .await
    }

    async fn intercept(
        &self,
        raw: Vec<u8>,
        request_raw: Option<Vec<u8>>,
        url: String,
        bus: &EventBus,
        request: bool,
    ) -> Result<InterceptionResolution> {
        let direction = if request { "request" } else { "response" };
        let _operation = logging::OperationGuard::new(format!("proxy.interception.{direction}"));
        let id = Uuid::new_v4().to_string();
        let started = Instant::now();
        let message_bytes = raw.len();
        let (sender, receiver) = oneshot::channel();
        let event = if request {
            InterceptionEvent::Request {
                id: id.clone(),
                raw,
                url: url.clone(),
            }
        } else {
            InterceptionEvent::Response {
                id: id.clone(),
                raw,
                request_raw: request_raw.unwrap_or_default(),
                url: url.clone(),
            }
        };
        {
            let mut state = self.state.lock().await;
            if !state.enabled {
                tracing::debug!(
                    target: "witness_lib::network::interception",
                    phase = "bypassed",
                    direction,
                    interception_id = %id,
                    url = %logging::safe_url(url.as_str()),
                    message_bytes,
                    reason = "disabled",
                    "interception bypassed because interception is disabled"
                );
                return Ok(InterceptionResolution::Forward);
            }
            state.pending.insert(
                id.clone(),
                PendingInterception {
                    sender,
                    event: event.clone(),
                },
            );
            tracing::info!(
                target: "witness_lib::network::interception",
                phase = "waiting_for_resolution",
                direction,
                interception_id = %id,
                url = %logging::safe_url(url.as_str()),
                message_bytes,
                pending_count = state.pending.len(),
                "interception paused traffic and is waiting for UI resolution"
            );
        }
        bus.publish(Event::Interception(event));
        let resolution = match receiver.await {
            Ok(resolution) => resolution,
            Err(_) => InterceptionResolution::Forward,
        };
        self.state.lock().await.pending.remove(&id);
        let action = match &resolution {
            InterceptionResolution::Forward => "forward",
            InterceptionResolution::Drop => "drop",
            InterceptionResolution::Modify(_) => "modify",
        };
        let modified_bytes = match &resolution {
            InterceptionResolution::Modify(raw) => Some(raw.len()),
            _ => None,
        };
        tracing::info!(
            target: "witness_lib::network::interception",
            phase = "resolved",
            direction,
            interception_id = %id,
            action,
            modified_bytes,
            duration_ms = started.elapsed().as_millis() as u64,
            "interception resolved"
        );
        bus.publish(Event::Interception(InterceptionEvent::Resolved {
            id,
            action: action.into(),
        }));
        Ok(resolution)
    }

    pub async fn resolve(&self, id: &str, resolution: InterceptionResolution) -> bool {
        let action = match &resolution {
            InterceptionResolution::Forward => "forward",
            InterceptionResolution::Drop => "drop",
            InterceptionResolution::Modify(_) => "modify",
        };
        let modified_bytes = match &resolution {
            InterceptionResolution::Modify(raw) => Some(raw.len()),
            _ => None,
        };
        let resolved = self
            .state
            .lock()
            .await
            .pending
            .remove(id)
            .is_some_and(|pending| pending.sender.send(resolution).is_ok());
        tracing::debug!(
            target: "witness_lib::network::interception",
            phase = "resolution_submitted",
            interception_id = %id,
            action,
            modified_bytes,
            resolved,
            "interception resolution submitted"
        );
        resolved
    }

    pub async fn set_enabled(&self, enabled: bool) -> usize {
        let pending = {
            let mut state = self.state.lock().await;
            state.enabled = enabled;
            if enabled {
                tracing::info!(
                    target: "witness_lib::network::interception",
                    phase = "enabled_state_changed",
                    enabled,
                    forwarded_pending = 0,
                    "interception enabled state changed"
                );
                return 0;
            }
            std::mem::take(&mut state.pending)
        };
        let forwarded = pending
            .into_values()
            .map(|pending| pending.sender.send(InterceptionResolution::Forward).is_ok())
            .filter(|sent| *sent)
            .count();
        tracing::info!(
            target: "witness_lib::network::interception",
            phase = "enabled_state_changed",
            enabled,
            forwarded_pending = forwarded,
            "interception enabled state changed"
        );
        forwarded
    }

    pub async fn republish_pending(&self, bus: &EventBus) -> usize {
        let events: Vec<InterceptionEvent> = self
            .state
            .lock()
            .await
            .pending
            .values()
            .map(|pending| pending.event.clone())
            .collect();
        let count = events.len();
        for event in events {
            bus.publish(Event::Interception(event));
        }
        count
    }

    pub async fn pending_count(&self) -> usize {
        self.state.lock().await.pending.len()
    }
}

#[cfg(test)]
mod tests {
    use tokio::task::JoinHandle;

    use super::*;
    use crate::event_bus::EventCategory;

    const REQUEST: &[u8] = b"GET /account HTTP/1.1\r\nHost: example.com\r\n\r\n";
    const RESPONSE: &[u8] = b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n";
    const URL: &str = "https://example.com/account";

    struct Held {
        id: String,
        outcome: JoinHandle<InterceptionResolution>,
    }

    async fn hold_request(manager: &InterceptionManager, bus: &EventBus, url: &str) -> Held {
        let mut events = bus.subscribe(Some(EventCategory::Interception));
        let (task_manager, task_bus, url) = (manager.clone(), bus.clone(), url.to_owned());
        let outcome = tokio::spawn(async move {
            task_manager
                .intercept_request(REQUEST.to_vec(), url, &task_bus)
                .await
                .expect("intercept request")
        });
        let Event::Interception(InterceptionEvent::Request { id, .. }) =
            events.recv().await.expect("receive interception event")
        else {
            panic!("expected a request interception event");
        };
        Held { id, outcome }
    }

    mod intercept_request {
        use super::*;

        #[tokio::test]
        async fn publishes_the_request_for_review() {
            let manager = InterceptionManager::new(true);
            let bus = EventBus::new(8);
            let mut events = bus.subscribe(Some(EventCategory::Interception));

            let task_manager = manager.clone();
            let task_bus = bus.clone();
            tokio::spawn(async move {
                task_manager
                    .intercept_request(REQUEST.to_vec(), URL.into(), &task_bus)
                    .await
            });

            let event = events.recv().await.expect("receive interception event");
            assert!(matches!(
                event,
                Event::Interception(InterceptionEvent::Request { raw, url, .. })
                    if raw == REQUEST && url == URL
            ));
        }

        #[tokio::test]
        async fn holds_the_request_until_it_is_resolved() {
            let manager = InterceptionManager::new(true);
            let bus = EventBus::new(8);

            let held = hold_request(&manager, &bus, URL).await;

            assert!(!held.outcome.is_finished());
            assert_eq!(manager.pending_count().await, 1);
        }

        #[tokio::test]
        async fn returns_the_edited_message_when_resolved_with_modify() {
            let manager = InterceptionManager::new(true);
            let bus = EventBus::new(8);
            let held = hold_request(&manager, &bus, URL).await;
            let edited = b"GET /admin HTTP/1.1\r\nHost: example.com\r\n\r\n".to_vec();

            manager
                .resolve(&held.id, InterceptionResolution::Modify(edited.clone()))
                .await;

            let outcome = held.outcome.await.expect("join interception task");
            assert!(matches!(outcome, InterceptionResolution::Modify(raw) if raw == edited));
            assert_eq!(manager.pending_count().await, 0);
        }

        #[tokio::test]
        async fn announces_the_chosen_action_once_resolved() {
            let manager = InterceptionManager::new(true);
            let bus = EventBus::new(8);
            let held = hold_request(&manager, &bus, URL).await;
            let mut events = bus.subscribe(Some(EventCategory::Interception));

            manager
                .resolve(&held.id, InterceptionResolution::Drop)
                .await;

            let event = events.recv().await.expect("receive resolution event");
            assert!(matches!(
                event,
                Event::Interception(InterceptionEvent::Resolved { id, action })
                    if id == held.id && action == "drop"
            ));
        }

        #[tokio::test]
        async fn forwards_immediately_when_interception_is_disabled() {
            let manager = InterceptionManager::new(false);
            let bus = EventBus::new(8);

            let outcome = manager
                .intercept_request(REQUEST.to_vec(), URL.into(), &bus)
                .await
                .expect("intercept request");

            assert!(matches!(outcome, InterceptionResolution::Forward));
            assert_eq!(manager.pending_count().await, 0);
        }
    }

    mod intercept_response {
        use super::*;

        #[tokio::test]
        async fn publishes_the_response_with_the_request_that_produced_it() {
            let manager = InterceptionManager::new(true);
            let bus = EventBus::new(8);
            let mut events = bus.subscribe(Some(EventCategory::Interception));

            let task_manager = manager.clone();
            let task_bus = bus.clone();
            tokio::spawn(async move {
                task_manager
                    .intercept_response(RESPONSE.to_vec(), REQUEST.to_vec(), URL.into(), &task_bus)
                    .await
            });

            let event = events.recv().await.expect("receive interception event");
            assert!(matches!(
                event,
                Event::Interception(InterceptionEvent::Response { raw, request_raw, .. })
                    if raw == RESPONSE && request_raw == REQUEST
            ));
        }
    }

    mod resolve {
        use super::*;

        #[tokio::test]
        async fn returns_false_for_an_unknown_id() {
            let manager = InterceptionManager::new(true);

            let resolved = manager
                .resolve("unknown-id", InterceptionResolution::Forward)
                .await;

            assert!(!resolved);
        }

        #[tokio::test]
        async fn accepts_only_the_first_resolution_for_a_message() {
            let manager = InterceptionManager::new(true);
            let bus = EventBus::new(8);
            let held = hold_request(&manager, &bus, URL).await;

            let first = manager
                .resolve(&held.id, InterceptionResolution::Drop)
                .await;
            let second = manager
                .resolve(&held.id, InterceptionResolution::Forward)
                .await;

            assert!(first);
            assert!(!second);
            let outcome = held.outcome.await.expect("join interception task");
            assert!(matches!(outcome, InterceptionResolution::Drop));
        }
    }

    mod set_enabled {
        use super::*;

        #[tokio::test]
        async fn disabling_forwards_every_held_message() {
            let manager = InterceptionManager::new(true);
            let bus = EventBus::new(8);
            let first = hold_request(&manager, &bus, "https://example.com/one").await;
            let second = hold_request(&manager, &bus, "https://example.com/two").await;

            let forwarded = manager.set_enabled(false).await;

            assert_eq!(forwarded, 2);
            for held in [first, second] {
                let outcome = held.outcome.await.expect("join interception task");
                assert!(matches!(outcome, InterceptionResolution::Forward));
            }
        }

        #[tokio::test]
        async fn enabling_keeps_held_messages_waiting() {
            let manager = InterceptionManager::new(true);
            let bus = EventBus::new(8);
            let held = hold_request(&manager, &bus, URL).await;

            let forwarded = manager.set_enabled(true).await;

            assert_eq!(forwarded, 0);
            assert!(!held.outcome.is_finished());
            assert_eq!(manager.pending_count().await, 1);
        }
    }

    mod republish_pending {
        use super::*;

        #[tokio::test]
        async fn publishes_every_held_message_again() {
            let manager = InterceptionManager::new(true);
            let bus = EventBus::new(8);
            let first = hold_request(&manager, &bus, "https://example.com/one").await;
            let second = hold_request(&manager, &bus, "https://example.com/two").await;
            let mut events = bus.subscribe(Some(EventCategory::Interception));

            let count = manager.republish_pending(&bus).await;

            let mut republished = Vec::new();
            for _ in 0..count {
                if let Event::Interception(InterceptionEvent::Request { id, .. }) =
                    events.recv().await.expect("receive republished event")
                {
                    republished.push(id);
                }
            }
            republished.sort();
            let mut expected = vec![first.id, second.id];
            expected.sort();
            assert_eq!(republished, expected);
        }
    }
}
