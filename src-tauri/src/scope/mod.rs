use std::{
    collections::HashMap,
    sync::{Arc, LazyLock, Mutex},
};

use regex::{Regex, RegexBuilder};
use serde::{Deserialize, Serialize};
use tokio::sync::RwLock;

use crate::{
    error::{Result, WitnessError},
    event_bus::{Event, EventBus, ScopeEvent},
};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScopeEntry {
    pub id: i64,
    pub pattern: String,
    pub is_regex: bool,
    pub include_subdomains: bool,
    pub is_in_scope: bool,
}

pub const MAX_PATTERN_LEN: usize = 512;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScopeSnapshot {
    pub entries: Vec<ScopeEntry>,
}

#[derive(Clone, Default)]
pub struct ScopeManager {
    state: Arc<RwLock<ScopeSnapshot>>,
}

impl ScopeManager {
    pub async fn replace(&self, snapshot: ScopeSnapshot) {
        *self.state.write().await = snapshot;
    }

    pub async fn snapshot(&self) -> ScopeSnapshot {
        self.state.read().await.clone()
    }

    pub async fn is_empty(&self) -> bool {
        self.state.read().await.entries.is_empty()
    }

    pub async fn add(&self, entry: ScopeEntry, bus: &EventBus) -> Result<()> {
        validate(&entry.pattern, entry.is_regex)?;
        let mut state = self.state.write().await;
        if state.entries.iter().any(|existing| existing.id == entry.id) {
            return Err(WitnessError::Other(anyhow::anyhow!(
                "scope entry id already exists"
            )));
        }
        state.entries.push(entry);
        bus.publish(Event::Scope(ScopeEvent::Changed));
        Ok(())
    }

    pub async fn remove(&self, id: i64, bus: &EventBus) {
        self.state
            .write()
            .await
            .entries
            .retain(|entry| entry.id != id);
        bus.publish(Event::Scope(ScopeEvent::Changed));
    }

    pub async fn update(&self, entry: ScopeEntry, bus: &EventBus) -> Result<()> {
        validate(&entry.pattern, entry.is_regex)?;
        let mut state = self.state.write().await;
        let existing = state
            .entries
            .iter_mut()
            .find(|existing| existing.id == entry.id)
            .ok_or_else(|| WitnessError::Other(anyhow::anyhow!("scope entry was not found")))?;
        *existing = entry;
        bus.publish(Event::Scope(ScopeEvent::Changed));
        Ok(())
    }

    pub async fn is_in_scope(&self, host: &str) -> bool {
        let state = self.state.read().await;
        let has_in_scope_rules = state.entries.iter().any(|entry| entry.is_in_scope);
        let in_scope = state
            .entries
            .iter()
            .filter(|entry| entry.is_in_scope)
            .any(|entry| matches(entry, host));
        let out_of_scope = state
            .entries
            .iter()
            .filter(|entry| !entry.is_in_scope)
            .any(|entry| matches(entry, host));
        (!has_in_scope_rules || in_scope) && !out_of_scope
    }
}

static REGEX_CACHE: LazyLock<Mutex<HashMap<String, Option<Regex>>>> =
    LazyLock::new(Default::default);

fn cached_regex(pattern: &str) -> Option<Regex> {
    let mut cache = REGEX_CACHE.lock().unwrap_or_else(|e| e.into_inner());
    if cache.len() > 256 {
        cache.clear();
    }
    cache
        .entry(pattern.to_string())
        .or_insert_with(|| {
            RegexBuilder::new(pattern)
                .case_insensitive(true)
                .build()
                .ok()
        })
        .clone()
}

fn matches(entry: &ScopeEntry, host: &str) -> bool {
    if entry.is_regex {
        return cached_regex(&entry.pattern).is_some_and(|regex| regex.is_match(host));
    }

    let host = host.trim_end_matches('.');
    let pattern = entry.pattern.trim_end_matches('.');
    host.eq_ignore_ascii_case(pattern)
        || (entry.include_subdomains
            && host.len() > pattern.len()
            && host.is_char_boundary(host.len() - pattern.len())
            && host[host.len() - pattern.len()..].eq_ignore_ascii_case(pattern)
            && host.as_bytes().get(host.len() - pattern.len() - 1) == Some(&b'.'))
}

pub fn validate(pattern: &str, is_regex: bool) -> Result<()> {
    if pattern.trim().is_empty() {
        return Err(WitnessError::Other(anyhow::anyhow!(
            "scope pattern cannot be empty"
        )));
    }
    if pattern.len() > MAX_PATTERN_LEN {
        return Err(WitnessError::Other(anyhow::anyhow!(
            "scope pattern exceeds 512 characters"
        )));
    }
    if is_regex {
        Regex::new(pattern).map_err(|error| WitnessError::Other(error.into()))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event_bus::EventCategory;

    fn rule(id: i64, pattern: &str) -> ScopeEntry {
        ScopeEntry {
            id,
            pattern: pattern.into(),
            is_regex: false,
            include_subdomains: false,
            is_in_scope: true,
        }
    }

    fn include(id: i64, host: &str) -> ScopeEntry {
        rule(id, host)
    }

    fn include_with_subdomains(id: i64, domain: &str) -> ScopeEntry {
        ScopeEntry {
            include_subdomains: true,
            ..rule(id, domain)
        }
    }

    fn exclude_with_subdomains(id: i64, domain: &str) -> ScopeEntry {
        ScopeEntry {
            is_in_scope: false,
            ..include_with_subdomains(id, domain)
        }
    }

    fn include_regex(id: i64, pattern: &str) -> ScopeEntry {
        ScopeEntry {
            is_regex: true,
            ..rule(id, pattern)
        }
    }

    async fn scope_of(entries: Vec<ScopeEntry>) -> ScopeManager {
        let scope = ScopeManager::default();
        scope.replace(ScopeSnapshot { entries }).await;
        scope
    }

    async fn ids(scope: &ScopeManager) -> Vec<i64> {
        scope
            .snapshot()
            .await
            .entries
            .iter()
            .map(|entry| entry.id)
            .collect()
    }

    mod is_in_scope {
        use super::*;

        #[tokio::test]
        async fn allows_every_host_when_there_are_no_rules() {
            let scope = ScopeManager::default();

            assert!(scope.is_in_scope("example.com").await);
        }

        #[tokio::test]
        async fn an_include_rule_leaves_other_hosts_out_of_scope() {
            let scope = scope_of(vec![include(1, "example.com")]).await;

            assert!(scope.is_in_scope("example.com").await);
            assert!(!scope.is_in_scope("example.net").await);
        }

        #[tokio::test]
        async fn an_exact_host_rule_does_not_cover_subdomains() {
            let scope = scope_of(vec![include(1, "example.com")]).await;

            assert!(!scope.is_in_scope("api.example.com").await);
        }

        #[tokio::test]
        async fn a_subdomain_rule_covers_the_domain_and_every_subdomain() {
            let scope = scope_of(vec![include_with_subdomains(1, "example.com")]).await;

            for host in ["example.com", "api.example.com", "v2.api.example.com"] {
                assert!(scope.is_in_scope(host).await, "{host}");
            }
        }

        #[tokio::test]
        async fn a_subdomain_rule_does_not_cover_lookalike_domains() {
            let scope = scope_of(vec![include_with_subdomains(1, "example.com")]).await;

            for host in ["notexample.com", "example.com.other.example", "example.co"] {
                assert!(!scope.is_in_scope(host).await, "{host}");
            }
        }

        #[tokio::test]
        async fn matches_hosts_regardless_of_case() {
            let scope = scope_of(vec![include_with_subdomains(1, "Example.com")]).await;

            assert!(scope.is_in_scope("API.EXAMPLE.COM").await);
        }

        #[tokio::test]
        async fn treats_a_fully_qualified_host_with_a_trailing_dot_as_the_same_host() {
            let scope = scope_of(vec![include(1, "example.com")]).await;

            assert!(scope.is_in_scope("example.com.").await);
        }

        #[tokio::test]
        async fn an_exclude_rule_overrides_a_matching_include_rule() {
            let scope = scope_of(vec![
                include_with_subdomains(1, "example.com"),
                exclude_with_subdomains(2, "auth.example.com"),
            ])
            .await;

            assert!(scope.is_in_scope("api.example.com").await);
            assert!(!scope.is_in_scope("login.auth.example.com").await);
        }

        #[tokio::test]
        async fn exclude_rules_alone_keep_every_other_host_in_scope() {
            let scope = scope_of(vec![exclude_with_subdomains(1, "telemetry.example.com")]).await;

            assert!(scope.is_in_scope("api.example.com").await);
            assert!(!scope.is_in_scope("telemetry.example.com").await);
        }

        #[tokio::test]
        async fn a_regex_rule_matches_hosts_regardless_of_case() {
            let scope = scope_of(vec![include_regex(1, r"^api\d+\.example\.com$")]).await;

            assert!(scope.is_in_scope("API2.Example.com").await);
            assert!(!scope.is_in_scope("web.example.com").await);
        }

        #[tokio::test]
        async fn an_invalid_regex_rule_matches_no_host() {
            // A snapshot loaded from a project file is not validated, so a broken
            // include rule must fail closed.
            let scope = scope_of(vec![include_regex(1, "(example")]).await;

            assert!(!scope.is_in_scope("example.com").await);
        }
    }

    mod validate {
        use super::*;

        #[test]
        fn rejects_a_blank_pattern() {
            for pattern in ["", "   "] {
                assert!(validate(pattern, false).is_err(), "{pattern:?}");
            }
        }

        #[test]
        fn accepts_a_pattern_at_the_length_limit() {
            let longest = "a".repeat(MAX_PATTERN_LEN);

            assert!(validate(&longest, false).is_ok());
        }

        #[test]
        fn rejects_a_pattern_over_the_length_limit() {
            let oversized = "a".repeat(MAX_PATTERN_LEN + 1);

            assert!(validate(&oversized, false).is_err());
        }

        #[test]
        fn rejects_a_regex_that_does_not_compile() {
            assert!(validate("(example", true).is_err());
        }

        #[test]
        fn does_not_compile_a_plain_host_pattern() {
            assert!(validate("(example", false).is_ok());
        }
    }

    mod scope_manager {
        use super::*;

        #[tokio::test]
        async fn add_announces_the_change() {
            let scope = ScopeManager::default();
            let bus = EventBus::new(8);
            let mut events = bus.subscribe(Some(EventCategory::Scope));

            scope.add(include(1, "example.com"), &bus).await.unwrap();

            let event = events.recv().await.unwrap();
            assert!(matches!(event, Event::Scope(ScopeEvent::Changed)));
        }

        #[tokio::test]
        async fn add_rejects_an_id_that_is_already_used() {
            let scope = scope_of(vec![include(1, "example.com")]).await;

            let result = scope
                .add(include(1, "example.net"), &EventBus::new(8))
                .await;

            assert!(result.is_err());
            assert_eq!(scope.snapshot().await.entries[0].pattern, "example.com");
        }

        #[tokio::test]
        async fn add_rejects_an_invalid_pattern() {
            let scope = ScopeManager::default();

            let result = scope
                .add(include_regex(1, "(example"), &EventBus::new(8))
                .await;

            assert!(result.is_err());
            assert!(scope.is_empty().await);
        }

        #[tokio::test]
        async fn update_replaces_the_entry_with_the_same_id() {
            let scope = scope_of(vec![include(1, "example.com"), include(2, "example.net")]).await;

            scope
                .update(include_with_subdomains(1, "example.org"), &EventBus::new(8))
                .await
                .unwrap();

            let entries = scope.snapshot().await.entries;
            assert_eq!(entries[0].pattern, "example.org");
            assert!(entries[0].include_subdomains);
        }

        #[tokio::test]
        async fn update_rejects_an_unknown_id() {
            let scope = scope_of(vec![include(1, "example.com")]).await;

            let result = scope
                .update(include(2, "example.net"), &EventBus::new(8))
                .await;

            assert!(result.is_err());
        }

        #[tokio::test]
        async fn remove_deletes_only_the_matching_entry() {
            let scope = scope_of(vec![include(1, "example.com"), include(2, "example.net")]).await;

            scope.remove(1, &EventBus::new(8)).await;

            assert_eq!(ids(&scope).await, [2]);
        }
    }
}
