//! [`CheckpointStore`] sahtesi: `SessionSnapshot`'ı bellekte tutar.
//!
//! Crash-recovery/resume akışlarını harici kalıcılık (SQLite/WAL) olmadan
//! test etmek içindir: save/load davranışı gerçek store'la aynı sözleşmeyi
//! taşır (bilinmeyen id → `Ok(None)`), süreklilik garantisini taşımaz.

use std::collections::HashMap;
use std::sync::Mutex;

use async_trait::async_trait;

use hermes_agent::ports::CheckpointStore;
use hermes_state::SessionSnapshot;

use crate::lock_guard;

/// Snapshot'ı `session_id` ile indeksleyen bellek-içi checkpoint sahtesi.
///
/// Aynı id'ye ikinci `save` öncekinin üzerine yazar (gerçek store'ların
/// upsert davranışına paralel); kopya döner, sahte ile testler arasında
/// aliasing olmaz.
#[derive(Debug, Default)]
pub struct InMemoryCheckpointStore {
    snapshots: Mutex<HashMap<String, SessionSnapshot>>,
}

impl InMemoryCheckpointStore {
    /// Boş store kurar.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Kayıtlı snapshot sayısı (test doğrulaması için).
    #[must_use]
    pub fn len(&self) -> usize {
        lock_guard(&self.snapshots).len()
    }

    /// Store boş mu?
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

#[async_trait]
impl CheckpointStore for InMemoryCheckpointStore {
    async fn save(&self, snapshot: &SessionSnapshot) -> anyhow::Result<()> {
        lock_guard(&self.snapshots).insert(snapshot.session_id.clone(), snapshot.clone());
        Ok(())
    }

    async fn load(&self, id: &str) -> anyhow::Result<Option<SessionSnapshot>> {
        Ok(lock_guard(&self.snapshots).get(id).cloned())
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use hermes_core::Message;

    use super::*;

    fn snapshot_with(session_id: &str, turn_count: u64) -> SessionSnapshot {
        let mut snapshot = SessionSnapshot::new(session_id);
        snapshot.append_message(Message::user("checkpoint öncesi"));
        for _ in 0..turn_count {
            snapshot.advance_turn();
        }
        snapshot
    }

    #[tokio::test]
    async fn save_then_load_roundtrips_snapshot() {
        let store = InMemoryCheckpointStore::new();
        assert!(store.is_empty());

        let original = snapshot_with("sess-1", 2);
        store.save(&original).await.unwrap();
        assert_eq!(store.len(), 1);

        let loaded = store.load("sess-1").await.unwrap();
        assert_eq!(loaded, Some(original));

        // Bilinmeyen id: hata değil, None (sözleşme).
        let unknown = store.load("sess-yok").await.unwrap();
        assert_eq!(unknown, None);
    }

    #[tokio::test]
    async fn save_overwrites_same_session_id() {
        let store = InMemoryCheckpointStore::new();
        store.save(&snapshot_with("sess-9", 1)).await.unwrap();
        store.save(&snapshot_with("sess-9", 5)).await.unwrap();
        assert_eq!(store.len(), 1);

        let loaded = store.load("sess-9").await.unwrap().unwrap();
        assert_eq!(loaded.turn_count, 5);

        // Farklı session kimlikleri bağımsız satırlardır.
        store.save(&snapshot_with("sess-10", 0)).await.unwrap();
        assert_eq!(store.len(), 2);
        assert!(store.load("sess-9").await.unwrap().is_some());
    }

    #[tokio::test]
    async fn loaded_snapshot_is_an_independent_copy() {
        let store = InMemoryCheckpointStore::new();
        let original = snapshot_with("sess-x", 1);
        store.save(&original).await.unwrap();

        let mut mutated = store.load("sess-x").await.unwrap().unwrap();
        mutated.advance_turn();
        assert_eq!(mutated.turn_count, 2);

        // Store'daki kayıt değişmemeli (kopya dönüş sözleşmesi).
        let fresh = store.load("sess-x").await.unwrap().unwrap();
        assert_eq!(fresh, original);
    }
}
