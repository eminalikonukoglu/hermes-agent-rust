//! Saat sahtesi: elle ilerletilebilir sanal zaman.
//!
//! Deadline/backoff sınıflandıran mantıkları **deterministik** test etmek
//! içindir: gerçek uyku yerine `advance` ile zaman elle ilerletilir.

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

/// Elle ilerletilebilir saat.
///
/// Unix-epoch milisaniyesi tabanında çalışır: [`FakeClock::starting_at`]
/// ile verilen taban noktasından itibaren [`FakeClock::advance`] kadar
/// sanal süre birikir. Birden çok bileşen arasında paylaşım için çağıran
/// `Arc` ile sarabilir (birikim atomiktir).
#[derive(Debug, Default)]
pub struct FakeClock {
    base_unix_millis: u64,
    elapsed_millis: AtomicU64,
}

impl FakeClock {
    /// Epoch 0'dan başlayan saat (deterministik sıfır zaman).
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Verilen Unix-epoch milisaniyesinden başlayan saat.
    #[must_use]
    pub fn starting_at(unix_millis: u64) -> Self {
        Self {
            base_unix_millis: unix_millis,
            elapsed_millis: AtomicU64::new(0),
        }
    }

    /// Sanal zamanı ilerletir (uyku yok; anlıktır).
    pub fn advance(&self, amount: Duration) {
        let millis = u64::try_from(amount.as_millis()).unwrap_or(u64::MAX);
        self.elapsed_millis.fetch_add(millis, Ordering::SeqCst);
    }

    /// Başlangıçtan beri biriken sanal süre.
    #[must_use]
    pub fn elapsed(&self) -> Duration {
        Duration::from_millis(self.elapsed_millis.load(Ordering::SeqCst))
    }

    /// Taban + birikmiş sürenin Unix-epoch milisaniyesi.
    #[must_use]
    pub fn unix_millis(&self) -> u64 {
        self.base_unix_millis
            .saturating_add(self.elapsed_millis.load(Ordering::SeqCst))
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    #[test]
    fn starts_at_base_with_zero_elapsed() {
        let clock = FakeClock::starting_at(1_700_000_000_000);
        assert_eq!(clock.unix_millis(), 1_700_000_000_000);
        assert_eq!(clock.elapsed(), Duration::ZERO);
    }

    #[test]
    fn advance_accumulates_duration() {
        let clock = FakeClock::new();
        clock.advance(Duration::from_millis(1_500));
        assert_eq!(clock.elapsed(), Duration::from_millis(1_500));
        clock.advance(Duration::from_millis(500));
        assert_eq!(clock.elapsed(), Duration::from_millis(2_000));
        // Base 0 + birikim: unix_millis birikimi izler.
        assert_eq!(clock.unix_millis(), 2_000);
    }

    #[test]
    fn default_starts_at_epoch_zero() {
        let clock = FakeClock::default();
        assert_eq!(clock.unix_millis(), 0);
        // Saniye altı girdiler milisaniyeye doğru kroplanır (sanal saat sözleşmesi).
        let clock = FakeClock::new();
        clock.advance(Duration::from_micros(1_999_999));
        assert_eq!(clock.unix_millis(), 1_999);
    }
}
