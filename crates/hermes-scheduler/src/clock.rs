//! Enjekte edilebilir monotonik saat.
//!
//! TTL/kira ve token kovası gibi zamana duyarlı bileşenler [`Clock`] soyutlamasıyla
//! çalışır; testler [`VirtualClock`] ile uykusuz ve deterministik kalır
//! (docs/09 §14.1 "saat bağımlılığı yok — sanal saat" ilkesi).

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

/// Monotonik milisaniye kaynağı.
///
/// `now_ms` çağrılar arasında geri gitmez; kiraların bitiş zamanları bu saatle
/// karşılaştırılır. Sıfır noktasının anlamı saat gerçeklemesine bağlıdır.
pub trait Clock: Send + Sync {
    /// Şu anki monotonic zaman (milisaniye).
    fn now_ms(&self) -> u64;
}

/// Gerçek zamana dayalı saat; yapım anından itibaren geçen süreyi ölçer.
#[derive(Debug)]
pub struct SystemClock {
    start: Instant,
}

impl SystemClock {
    /// Yapım anına sabitlenmiş saat üretir.
    pub fn new() -> Self {
        Self {
            start: Instant::now(),
        }
    }
}

impl Default for SystemClock {
    fn default() -> Self {
        Self::new()
    }
}

impl Clock for SystemClock {
    fn now_ms(&self) -> u64 {
        self.start.elapsed().as_millis() as u64
    }
}

/// Test/kontrol amaçlı sanal saat: zaman yalnızca elle ilerletilir, uykuya gerek yoktur.
#[derive(Debug)]
pub struct VirtualClock {
    now_ms: AtomicU64,
}

impl VirtualClock {
    /// Verilen başlangıç değeriyle sanal saat.
    pub fn new(start_ms: u64) -> Self {
        Self {
            now_ms: AtomicU64::new(start_ms),
        }
    }

    /// Saati ileri sarar (zaman geriye dönük sarmalamayı desteklemez).
    pub fn advance_ms(&self, delta_ms: u64) {
        self.now_ms.fetch_add(delta_ms, Ordering::SeqCst);
    }
}

impl Clock for VirtualClock {
    fn now_ms(&self) -> u64 {
        self.now_ms.load(Ordering::SeqCst)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn virtual_clock_starts_and_advances() {
        let clock = VirtualClock::new(42);
        assert_eq!(clock.now_ms(), 42);
        clock.advance_ms(58);
        assert_eq!(clock.now_ms(), 100);
    }

    #[test]
    fn system_clock_is_monotonic() {
        let clock = SystemClock::new();
        let first = clock.now_ms();
        assert!(first <= clock.now_ms());
    }
}
