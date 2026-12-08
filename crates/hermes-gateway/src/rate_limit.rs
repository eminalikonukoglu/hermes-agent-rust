//! Kanal başına token-bucket hız sınırı.
//!
//! PLAN §11 "Rate limiting": klasik token bucket — `capacity` anlık burst,
//! `per_minute` ortalama hız. Saat bağımsız çekirdek: mutasyonlar `now_ms`
//! parametresi alır (üretimde [`crate::util::now_unix_ms`], testlerde sentetik
//! saat) — deterministik test, mock'suz zaman yalası.
//!
//! 429 backoff: göndericiler [`crate::error::GatewayError::RateLimited`]
//! döndürür; [`crate::delivery::DeliveryTracker`] yeniden denemeyi sunucu
//! bildirimiyle planlar. Bucket'ın kendisi beklemez (blok klamalar pump
//! iş parçacığını kaybeder); "sınırlı" kararı üst katmana iletilir.

use std::collections::HashMap;

/// Token bucket kararı.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum RateDecision {
    /// Hak verildi (`amount` düşüldü).
    Allowed,
    /// Hak yok; `retry_after_ms` sonra yeniden dene.
    Limited {
        /// Beklenmesi önerilen süre (ms).
        retry_after_ms: u64,
    },
}

/// Tek kanalın token bucket'ı.
#[derive(Debug, Clone, PartialEq)]
pub struct TokenBucket {
    capacity: f64,
    refill_per_ms: f64,
    tokens: f64,
    last_ms: u64,
}

impl TokenBucket {
    /// Yeni bucket: `capacity` maksimum burst, `per_minute` ortalama hız.
    ///
    /// # Panics yok
    /// Sıfır/eksi kapasite 1'e, sıfır hıza karşı savunulur (`per_minute <= 0`
    /// → hiç refill olmaz; capacity yine de harcanabilir).
    #[must_use]
    pub fn new(capacity: u32, per_minute: f64) -> Self {
        let capacity = f64::from(capacity.max(1));
        Self {
            capacity,
            refill_per_ms: if per_minute > 0.0 {
                per_minute / 60_000.0
            } else {
                0.0
            },
            tokens: capacity,
            last_ms: 0,
        }
    }

    /// `now_ms`'te `amount` token düşmeye çalışır; sonucu döner.
    pub fn try_acquire_at(&mut self, now_ms: u64, amount: f64) -> RateDecision {
        self.refill_to(now_ms);
        if self.tokens >= amount {
            self.tokens -= amount;
            RateDecision::Allowed
        } else {
            let retry_after_ms = self.ms_until(amount);
            RateDecision::Limited { retry_after_ms }
        }
    }

    /// Anlık (son güncel) token bakiyesi.
    #[must_use]
    pub fn available(&self) -> f64 {
        self.tokens
    }

    /// Ortalama hız (dakikada token).
    #[must_use]
    pub fn per_minute(&self) -> f64 {
        self.refill_per_ms * 60_000.0
    }

    /// Kapasite.
    #[must_use]
    pub fn capacity(&self) -> f64 {
        self.capacity
    }

    /// Şu anki refil oranından `amount` token için beklenen ms (tavan yuvarlama).
    fn ms_until(&self, amount: f64) -> u64 {
        if self.refill_per_ms <= 0.0 {
            // Hiç refill yok — 1 sn yerine sabit pragmatik bekleme bildir.
            return 1_000;
        }
        let deficit = (amount - self.tokens).max(0.0);
        ((deficit / self.refill_per_ms).ceil() as u64).max(1)
    }

    /// Bakiyeyi `now_ms`'e kadar refill eder.
    fn refill_to(&mut self, now_ms: u64) {
        let elapsed = now_ms.saturating_sub(self.last_ms);
        if elapsed > 0 {
            self.tokens = (self.tokens + elapsed as f64 * self.refill_per_ms).min(self.capacity);
            self.last_ms = now_ms;
        }
        // Saat gerilemesi (elapsed == 0): bakiye korunur, zaman damgası yedirilmez.
    }
}

/// Kanal başına ayrı bucket'lar; kayıtsız kanal varsayılan bucket'ı kullanır.
#[derive(Debug, Clone)]
pub struct ChannelRateLimiter {
    default: TokenBucket,
    buckets: HashMap<String, TokenBucket>,
}

impl ChannelRateLimiter {
    /// Hazır bucket'ı varsayılan yapan limiter.
    #[must_use]
    pub fn with_default_bucket(default: TokenBucket) -> Self {
        Self {
            default,
            buckets: HashMap::new(),
        }
    }

    /// Varsayılan bucket'lı limiter.
    #[must_use]
    pub fn new(default_capacity: u32, default_per_minute: f64) -> Self {
        Self::with_default_bucket(TokenBucket::new(default_capacity, default_per_minute))
    }

    /// Kanala özel bucket atar (builder zinciri).
    #[must_use]
    pub fn with_bucket(mut self, channel: impl Into<String>, bucket: TokenBucket) -> Self {
        self.buckets.insert(channel.into(), bucket);
        self
    }

    /// Kanala özel bucket'ı yerinde atar.
    pub fn set_bucket(&mut self, channel: impl Into<String>, bucket: TokenBucket) {
        self.buckets.insert(channel.into(), bucket);
    }

    /// Kanal için `amount` hak düşer.
    pub fn acquire_at(&mut self, channel: &str, now_ms: u64, amount: f64) -> RateDecision {
        match self.buckets.get_mut(channel) {
            Some(bucket) => bucket.try_acquire_at(now_ms, amount),
            None => self.default.try_acquire_at(now_ms, amount),
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    #[test]
    fn allows_burst_up_to_capacity_then_limits() {
        let mut bucket = TokenBucket::new(3, 60.0); // 1 token / sn refill
        assert_eq!(bucket.try_acquire_at(0, 1.0), RateDecision::Allowed);
        assert_eq!(bucket.try_acquire_at(0, 1.0), RateDecision::Allowed);
        assert_eq!(bucket.try_acquire_at(0, 1.0), RateDecision::Allowed);
        match bucket.try_acquire_at(0, 1.0) {
            RateDecision::Limited { retry_after_ms } => assert!(retry_after_ms >= 900),
            RateDecision::Allowed => panic!("sınır aşıldı"),
        }
    }

    #[test]
    fn refills_over_time_with_synthetic_clock() {
        let mut bucket = TokenBucket::new(1, 1_200.0); // 20 token/sn → 50 ms/token
        assert_eq!(bucket.try_acquire_at(0, 1.0), RateDecision::Allowed);
        assert!(matches!(
            bucket.try_acquire_at(20, 1.0),
            RateDecision::Limited { .. }
        ));
        assert_eq!(bucket.try_acquire_at(50, 1.0), RateDecision::Allowed);
    }

    #[test]
    fn capacity_caps_accumulated_tokens() {
        let mut bucket = TokenBucket::new(2, 6_000.0); // 100/s
        // 10 sn bekle → kapasite 2'yi aşmaz.
        assert_eq!(bucket.try_acquire_at(10_000, 2.0), RateDecision::Allowed);
        assert!(matches!(
            bucket.try_acquire_at(10_001, 1.0),
            RateDecision::Limited { .. }
        ));
    }

    #[test]
    fn backwards_clock_does_not_print_tokens() {
        let mut bucket = TokenBucket::new(1, 6_000.0);
        assert_eq!(bucket.try_acquire_at(1_000, 1.0), RateDecision::Allowed);
        // Geriye sıçrama: ekstra token basılmaz, hâlâ sınırlı.
        assert!(matches!(
            bucket.try_acquire_at(500, 1.0),
            RateDecision::Limited { .. }
        ));
    }

    #[test]
    fn per_channel_buckets_are_isolated() {
        let telegram = TokenBucket::new(1, 60.0);
        let mut limiter = ChannelRateLimiter::new(10, 6_000.0).with_bucket("telegram", telegram);

        assert_eq!(
            limiter.acquire_at("telegram", 0, 1.0),
            RateDecision::Allowed
        );
        assert!(matches!(
            limiter.acquire_at("telegram", 0, 1.0),
            RateDecision::Limited { .. }
        ));
        // Varsayılan bucket etkilenmedi.
        assert_eq!(limiter.acquire_at("slack", 0, 1.0), RateDecision::Allowed);
    }

    #[test]
    fn zero_rate_still_reportable() {
        let mut bucket = TokenBucket::new(1, 0.0);
        assert_eq!(bucket.try_acquire_at(0, 1.0), RateDecision::Allowed);
        match bucket.try_acquire_at(0, 1.0) {
            RateDecision::Limited { retry_after_ms } => assert_eq!(retry_after_ms, 1_000),
            RateDecision::Allowed => panic!("sıfır hız sınırsız olamaz"),
        }
    }
}
