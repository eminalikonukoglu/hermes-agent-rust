//! L1 — Working Memory: aktif turn bağlamı, tamamen RAM'de.
//!
//! docs/06 §4.1 L1 profili: diske asla yazılmaz, TTL = session yaşamı.
//! v0 taşıyıcısı: `tokio::sync::RwLock` arkasında sabit kapasiteli **ring
//! buffer** — kapasite dolduğunda en eski giriş sessizce düşer (eviction),
//! en yeni giriş her zaman erişilebilir. Prompt-cache dostu kullanım:
//! L1 içeriği kullanıcı/tool mesajı yoluyla taşınır (docs/06 §4.1 notu).

use std::collections::VecDeque;

use serde::{Deserialize, Serialize};
use tokio::sync::RwLock;

/// L1'e yazılan tek giriş: aktif turn'in kırpığı.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkingItem {
    /// Turn sırası (session içinde artan).
    pub turn: i64,
    /// Girişin geldiği session kimliği (L1→L2 flush adaylığı için).
    pub session_id: String,
    /// Giriş metni (kırpılmış durum/task özeti).
    pub text: String,
}

/// L1 Working Memory: paylaşımlı, eşzamanlı, sabit kapasiteli ring buffer.
///
/// Tüm erişimler `&self` üzerinden yapılır; iç durum `RwLock` ile korunur.
/// Klonlanabilir: tüm klonlar aynı tamponu paylaşır.
#[derive(Debug)]
pub struct WorkingMemory {
    inner: RwLock<RingState>,
}

#[derive(Debug)]
struct RingState {
    buffer: VecDeque<WorkingItem>,
    capacity: usize,
}

impl WorkingMemory {
    /// Verilen kapasiteyle ring oluşturur; kapasite 0 olamaz.
    ///
    /// # Panics
    /// Kapasite 0 ise (programlama hatası; ayar katmanı bunu öncelemelidir).
    #[must_use]
    pub fn new(capacity: usize) -> Self {
        assert!(capacity > 0, "L1 kapasitesi 0 olamaz");
        Self {
            inner: RwLock::new(RingState {
                buffer: VecDeque::with_capacity(capacity),
                capacity,
            }),
        }
    }

    /// Girişi ring'e yazar; kapasite dolduysa düşürülen en eski girişi döner.
    pub async fn push(&self, item: WorkingItem) -> Option<WorkingItem> {
        let mut state = self.inner.write().await;
        let evicted = if state.buffer.len() >= state.capacity {
            state.buffer.pop_front()
        } else {
            None
        };
        state.buffer.push_back(item);
        evicted
    }

    /// En yeni `limit` girişi **yeni→eski** sırayla döner.
    pub async fn recent(&self, limit: usize) -> Vec<WorkingItem> {
        let state = self.inner.read().await;
        state
            .buffer
            .iter()
            .rev()
            .take(limit)
            .cloned()
            .collect()
    }

    /// Şu anki giriş sayısı.
    pub async fn len(&self) -> usize {
        self.inner.read().await.buffer.len()
    }

    /// Ring boş mu?
    pub async fn is_empty(&self) -> bool {
        self.inner.read().await.buffer.is_empty()
    }

    /// Ring'in ilan edilen kapasitesi.
    pub async fn capacity(&self) -> usize {
        self.inner.read().await.capacity
    }

    /// Tüm girişleri siler (session sonu flush adaylarını çıkardıktan sonra).
    pub async fn clear(&self) {
        self.inner.write().await.buffer.clear();
    }

    /// Flush adaylığı: tüm girişleri eski→yeni sırayla çıkarıp döner ve
    /// ring'i temizler (docs/06 §4.1 "session sonunda flush L2'ye aday").
    pub async fn drain(&self) -> Vec<WorkingItem> {
        let mut state = self.inner.write().await;
        state.buffer.drain(..).collect()
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    fn item(turn: i64, text: &str) -> WorkingItem {
        WorkingItem {
            turn,
            session_id: "sess-1".to_owned(),
            text: text.to_owned(),
        }
    }

    #[tokio::test]
    async fn ring_keeps_capacity_and_evicts_oldest() {
        let memory = WorkingMemory::new(3);
        assert_eq!(memory.push(item(1, "a")).await, None);
        assert_eq!(memory.push(item(2, "b")).await, None);
        assert_eq!(memory.push(item(3, "c")).await, None);
        // Kapasite doldu: en eski (turn 1) düşer.
        assert_eq!(memory.push(item(4, "d")).await, Some(item(1, "a")));
        assert_eq!(memory.len().await, 3);
        assert_eq!(memory.capacity().await, 3);
    }

    #[tokio::test]
    async fn recent_returns_newest_first() {
        let memory = WorkingMemory::new(5);
        for turn in 1..=4 {
            memory.push(item(turn, "x")).await;
        }
        let recent = memory.recent(2).await;
        assert_eq!(recent.len(), 2);
        assert_eq!(recent[0].turn, 4);
        assert_eq!(recent[1].turn, 3);
    }

    #[tokio::test]
    async fn recent_limit_over_capacity_is_safe() {
        let memory = WorkingMemory::new(2);
        memory.push(item(1, "a")).await;
        memory.push(item(2, "b")).await;
        let recent = memory.recent(10).await;
        assert_eq!(recent.len(), 2);
        assert_eq!(recent[0].turn, 2);
    }

    #[tokio::test]
    async fn clear_and_drain_reset_state() {
        let memory = WorkingMemory::new(4);
        for turn in 1..=3 {
            memory.push(item(turn, "t")).await;
        }
        memory.clear().await;
        assert!(memory.is_empty().await);

        for turn in 1..=3 {
            memory.push(item(turn, "t")).await;
        }
        let drained = memory.drain().await;
        assert_eq!(drained.len(), 3);
        assert_eq!(drained[0].turn, 1, "drain eski→yeni sıra verir");
        assert!(memory.is_empty().await);
    }
}
