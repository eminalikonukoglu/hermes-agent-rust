//! Steer kuyruğu — `/steer` parity: kullanıcı yönlendirmesi turn İÇİNDE yalnız
//! güvenli noktada (tool round sınırı / model dönüş anı) işlenir (ADR 0007 §2,
//! docs/03 §7.7).
//!
//! Sözleşme:
//! - Kuyruk çok-producer'lıdır (RPC/UI herhangi bir task'tan [`SteerQueue::push`]
//!   çağırabilir); loop tek consumer'dır ve drain'i yalnız güvenli noktada yapar.
//! - Mid-stream zorla kesme YOKTUR: akıştaki model çağrısı hiçbir koşulda
//!   steer yüzünden bölünmez; girdi sonraki güvenli noktaya kadar kuyrukta bekler
//!   (acil durdurma steer değildir — [`crate::InterruptHandle`]/cancel yolu ayrıdır).
//! - Turn içinde en fazla [`MAX_STEER_ROUNDS`] kez uygulanır (sonsuz
//!   steer↔yanıt ping-pong'una karşı Phase-1 güvenlik sınırı); limit aşılırsa
//!   kuyruğa alınan girdiler uygulamasız bekler ve sonraki turn'in Consumer'ına
//!   kalır.
//! - Rol alternasyonu: birden çok bekleyen girdi TEK user satırında
//!   birleştirilir (`assistant(tool_calls) → tool* → user` legal dizilimi
//!   korunur; ardışık user satırları üretilmez).

use std::collections::VecDeque;
use std::sync::Mutex;

/// Bir turn içinde steer'in uygulanabileceği en fazla güvenli nokta sayısı.
///
/// ADR 0007 §2'nin "sınırlı sayıda steer round'u" kararı; sayısal sınır
/// Phase-1 pragmatik seçimidir (dokümanda sabit verilmez) ve ping-pong
/// koruması amaçlar: limit aşılınca loop drain etmeyi bırakır.
pub const MAX_STEER_ROUNDS: u32 = 8;

/// Kuyruğa alınmış tek bir kullanıcı yönlendirmesi.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SteerInput {
    /// Yönlendirme metni (model'e user satırı olarak girer).
    pub text: String,
}

impl SteerInput {
    /// Metinden steer girdisi kurar.
    #[must_use]
    pub fn new(text: impl Into<String>) -> Self {
        Self { text: text.into() }
    }
}

impl From<&str> for SteerInput {
    fn from(text: &str) -> Self {
        Self::new(text)
    }
}

impl From<String> for SteerInput {
    fn from(text: String) -> Self {
        Self { text }
    }
}

/// Steer girdisi kuyruğu: producers clone edip paylaşır, agent loop drain eder.
///
/// Kilit [`std::sync::Mutex`]'tir: `push`/`drain` bloklamaz, poisoning
/// durumunda (panik sonrası) kilit `into_inner` ile kurtarılır — kuyruk
/// verisinin kaybı tekil girdi kaybından daha kötü değildir.
#[derive(Debug, Default)]
pub struct SteerQueue {
    inner: Mutex<VecDeque<SteerInput>>,
}

impl SteerQueue {
    /// Boş kuyruk.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Yönlendirmeyi kuyruğa alır (FIFO).
    pub fn push(&self, input: impl Into<SteerInput>) {
        let mut guard = match self.inner.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        guard.push_back(input.into());
    }

    /// Bekleyen tüm girdileri FIFO sırayla boşaltır; kuyruk boşalır.
    #[must_use]
    pub fn drain(&self) -> Vec<SteerInput> {
        let mut guard = match self.inner.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        guard.drain(..).collect()
    }

    /// Bekleyen girdi sayısı.
    #[must_use]
    pub fn len(&self) -> usize {
        match self.inner.lock() {
            Ok(guard) => guard.len(),
            Err(poisoned) => poisoned.into_inner().len(),
        }
    }

    /// Kuyruk boş mu?
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    #[test]
    fn fifo_order_is_preserved() {
        let queue = SteerQueue::new();
        queue.push("önce bu");
        queue.push(SteerInput::new("sonra bu"));
        let drained = queue.drain();
        assert_eq!(
            drained,
            vec![SteerInput::new("önce bu"), SteerInput::new("sonra bu")]
        );
        assert!(queue.is_empty());
        assert!(queue.drain().is_empty());
    }

    #[test]
    fn len_and_is_empty_track_pending_inputs() {
        let queue = SteerQueue::new();
        assert!(queue.is_empty());
        queue.push("a");
        queue.push("b");
        assert_eq!(queue.len(), 2);
        assert!(!queue.is_empty());
        let _ = queue.drain();
        assert_eq!(queue.len(), 0);
    }
}
