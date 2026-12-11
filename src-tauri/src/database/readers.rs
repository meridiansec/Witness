use std::{
    path::Path,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    },
};

use tokio::sync::{Mutex, OwnedMutexGuard};

use super::Database;
use crate::error::Result;

pub const READER_CONNECTIONS: usize = 2;

pub type ReaderGuard = OwnedMutexGuard<Option<Database>>;

#[derive(Clone)]
pub struct DatabaseReaders {
    slots: Arc<[Arc<Mutex<Option<Database>>>]>,
    next: Arc<AtomicUsize>,
}

impl Default for DatabaseReaders {
    fn default() -> Self {
        Self {
            slots: (0..READER_CONNECTIONS)
                .map(|_| Arc::new(Mutex::new(None)))
                .collect(),
            next: Arc::new(AtomicUsize::new(0)),
        }
    }
}

impl DatabaseReaders {
    pub fn open_connections(project_path: &Path) -> Result<Vec<Database>> {
        (0..READER_CONNECTIONS)
            .map(|_| Database::open_reader(project_path))
            .collect()
    }

    pub async fn install(&self, connections: Vec<Database>) {
        let mut connections = connections.into_iter();
        for slot in self.slots.iter() {
            *slot.lock().await = connections.next();
        }
    }

    pub async fn close(&self) {
        for slot in self.slots.iter() {
            *slot.lock().await = None;
        }
    }

    pub fn try_close(&self) -> bool {
        let guards: Option<Vec<_>> = self.slots.iter().map(|slot| slot.try_lock().ok()).collect();
        let Some(mut guards) = guards else {
            return false;
        };
        for guard in &mut guards {
            **guard = None;
        }
        true
    }

    pub async fn is_open(&self) -> bool {
        self.slots[0].lock().await.is_some()
    }

    pub async fn acquire(&self) -> ReaderGuard {
        if let Some(guard) = self.try_acquire() {
            return guard;
        }
        self.next_slot().lock_owned().await
    }

    pub fn blocking_acquire(&self) -> ReaderGuard {
        if let Some(guard) = self.try_acquire() {
            return guard;
        }
        self.next_slot().blocking_lock_owned()
    }

    fn try_acquire(&self) -> Option<ReaderGuard> {
        self.slots
            .iter()
            .find_map(|slot| slot.clone().try_lock_owned().ok())
    }

    fn next_slot(&self) -> Arc<Mutex<Option<Database>>> {
        let index = self.next.fetch_add(1, Ordering::Relaxed) % self.slots.len();
        self.slots[index].clone()
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::database::test_fixtures::Exchange;
    use crate::database::HistoryFilter;
    use crate::test_support::temp_database;

    async fn open_pool(project: &Path) -> DatabaseReaders {
        let readers = DatabaseReaders::default();
        readers
            .install(DatabaseReaders::open_connections(project).expect("open reader connections"))
            .await;
        readers
    }

    #[tokio::test]
    async fn reports_open_only_while_connections_are_installed() {
        let (dir, _writer) = temp_database();
        let readers = DatabaseReaders::default();
        assert!(!readers.is_open().await);

        readers
            .install(DatabaseReaders::open_connections(dir.path()).unwrap())
            .await;
        assert!(readers.is_open().await);

        readers.close().await;
        assert!(!readers.is_open().await);
    }

    #[tokio::test]
    async fn acquire_returns_a_connection_that_sees_committed_history() {
        let (dir, mut writer) = temp_database();
        let readers = open_pool(dir.path()).await;
        Exchange::get("login", "example.com", "/login").insert(&mut writer);

        let guard = readers.acquire().await;

        let reader = guard.as_ref().expect("installed connection");
        let page = reader
            .query_history_page(&HistoryFilter::default(), 0, 100)
            .unwrap();
        assert_eq!(page.total, 1);
    }

    #[tokio::test]
    async fn acquire_waits_until_a_busy_connection_is_released() {
        let (dir, _writer) = temp_database();
        let readers = open_pool(dir.path()).await;
        let busy: Vec<ReaderGuard> = vec![readers.acquire().await, readers.acquire().await];
        let waiting = tokio::spawn({
            let readers = readers.clone();
            async move { readers.acquire().await.is_some() }
        });
        tokio::task::yield_now().await;
        assert!(!waiting.is_finished());

        drop(busy);

        assert!(waiting.await.unwrap());
    }

    #[tokio::test]
    async fn try_close_refuses_while_a_connection_is_in_use() {
        let (dir, _writer) = temp_database();
        let readers = open_pool(dir.path()).await;
        let _in_use = readers.acquire().await;

        assert!(!readers.try_close());
    }

    #[tokio::test]
    async fn try_close_closes_idle_connections() {
        let (dir, _writer) = temp_database();
        let readers = open_pool(dir.path()).await;

        assert!(readers.try_close());

        assert!(!readers.is_open().await);
    }
}
