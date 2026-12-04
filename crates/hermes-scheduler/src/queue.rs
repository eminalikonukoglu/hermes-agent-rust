//! Sınırlı görev kuyruğu: kapasite dolunca RED; kuyruk asla kapatılamaz ve
//! bekletmez.
//!
//! docs/09 §6.2 "bounded kanallar zorunludur" ilkesinin görev kuyruğu karşılığı:
//! tam kuyruk [`QueueError::Full`] döndürür, arayan (orkestratör) kendi
//! kuyruğunu yönetir. Pop sırasında basit öncelik sıçraması yapılır: en yüksek
//! öncelikli öğe çıkar, eşit öncelikte ekleme (FIFO) sırası korunur.

use std::collections::VecDeque;
use std::sync::Mutex;

use thiserror::Error;

use crate::lock;
use crate::priority::Priority;

/// Kuyruk hataları.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum QueueError {
    /// Kapasite dolu; öğe kabul edilmedi. Kuyruk bekletmez — arayan yeniden
    /// dener ya da kendi kuyruğunda bekletir.
    #[error("kuyruk dolu (kapasite {0})")]
    Full(usize),
}

/// Kuyruk iç girdisi.
#[derive(Debug)]
struct QueueEntry<T> {
    seq: u64,
    priority: Priority,
    item: T,
}

/// Kuyruk iç durumu.
#[derive(Debug)]
struct QueueInner<T> {
    entries: VecDeque<QueueEntry<T>>,
    next_seq: u64,
}

/// Sınırlı, öncelik sıçramalı FIFO kuyruk.
///
/// Bilinçli tasarım (docs/09 §13 parity): `close`/`shutdown` metodu YOKTUR —
/// kuyruk kapatılamaz; tüketici bitişi kendi protokolüyle yönetir. Kapasite 0
/// verilirse her `push` reddedilen (dejenere) kuyruk elde edilir.
#[derive(Debug)]
pub struct BoundedTaskQueue<T> {
    capacity: usize,
    inner: Mutex<QueueInner<T>>,
}

impl<T> BoundedTaskQueue<T> {
    /// Verilen kapasiteyle kuyruk.
    pub fn new(capacity: usize) -> Self {
        Self {
            capacity,
            inner: Mutex::new(QueueInner {
                entries: VecDeque::new(),
                next_seq: 0,
            }),
        }
    }

    /// Kapasite.
    pub fn capacity(&self) -> usize {
        self.capacity
    }

    /// Öğe sayısı.
    pub fn len(&self) -> usize {
        lock(&self.inner).entries.len()
    }

    /// Kuyruk boş mu?
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Öğeyi verilen öncelikle ekler; kapasite doluysa [`QueueError::Full`].
    pub fn push(&self, item: T, priority: Priority) -> Result<(), QueueError> {
        let mut inner = lock(&self.inner);
        if inner.entries.len() >= self.capacity {
            return Err(QueueError::Full(self.capacity));
        }
        let seq = inner.next_seq;
        inner.next_seq += 1;
        inner.entries.push_back(QueueEntry {
            seq,
            priority,
            item,
        });
        Ok(())
    }

    /// En yüksek öncelikli öğeyi çıkarır; eşit öncelikte en erken eklenen (FIFO).
    /// Kuyruk boşsa `None`.
    pub fn pop(&self) -> Option<T> {
        let mut inner = lock(&self.inner);
        let mut best = 0usize;
        for (idx, entry) in inner.entries.iter().enumerate().skip(1) {
            let incumbent = &inner.entries[best];
            if entry.priority > incumbent.priority
                || (entry.priority == incumbent.priority && entry.seq < incumbent.seq)
            {
                best = idx;
            }
        }
        inner.entries.remove(best).map(|entry| entry.item)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `unwrap`/`expect` workspace lint'i yasak; hata beklenmeyen durumda açık
    /// mesajla panikleyen yardımcı.
    fn push_ok<T>(queue: &BoundedTaskQueue<T>, item: T, priority: Priority) {
        match queue.push(item, priority) {
            Ok(()) => {}
            Err(err) => panic!("push reddedildi: {err}"),
        }
    }

    #[test]
    fn fifo_when_priorities_are_equal() {
        let queue = BoundedTaskQueue::new(4);
        push_ok(&queue, "bir", Priority::Normal);
        push_ok(&queue, "iki", Priority::Normal);
        push_ok(&queue, "üç", Priority::Normal);
        assert_eq!(queue.pop(), Some("bir"));
        assert_eq!(queue.pop(), Some("iki"));
        assert_eq!(queue.pop(), Some("üç"));
        assert_eq!(queue.pop(), None);
    }

    #[test]
    fn higher_priority_jumps_ahead() {
        let queue = BoundedTaskQueue::new(8);
        push_ok(&queue, "düşük-a", Priority::Low);
        push_ok(&queue, "düşük-b", Priority::Low);
        push_ok(&queue, "yüksek", Priority::High);
        assert_eq!(queue.pop(), Some("yüksek"));
        // eşit öncelikte FIFO korunur
        assert_eq!(queue.pop(), Some("düşük-a"));
        assert_eq!(queue.pop(), Some("düşük-b"));
    }

    #[test]
    fn full_queue_rejects_and_keeps_state() {
        let queue = BoundedTaskQueue::new(2);
        push_ok(&queue, "a", Priority::Normal);
        push_ok(&queue, "b", Priority::Normal);
        assert_eq!(queue.push("c", Priority::Normal), Err(QueueError::Full(2)));
        assert_eq!(queue.len(), 2);
        assert_eq!(queue.capacity(), 2);
        assert_eq!(queue.pop(), Some("a"));
        assert_eq!(queue.pop(), Some("b"));
    }

    #[test]
    fn zero_capacity_rejects_everything() {
        let queue = BoundedTaskQueue::<u8>::new(0);
        assert_eq!(queue.push(1, Priority::Normal), Err(QueueError::Full(0)));
        assert!(queue.is_empty());
        assert_eq!(queue.pop(), None);
    }
}
