//! Sağlık takibi: provider başına başarı/hata/latency EWMA skoru + basit
//! circuit breaker (docs/04 §5'in P0 alt kümesi).
//!
//! Skor formülü (docs/04 §5 paritesi, `[0,1]`):
//! `score = 1 − (0.5·hata_oranı + 0.3·timeout_oranı + 0.2·latency_ceza)`
//! — örnek yoksa iyimser `1.0` (bilinmeyen sağlığın cezalandırılmaması;
//! "yanlış-ceza kalıcı sakatlıktan iyidir" ilkesi). `latency_ceza`,
//! EWMA latency'nin hedef süreyi aşan payının normalized değeridir.
//!
//! Breaker: `open_after_failures` ardışık hata → `Open` (`cooldown`
//! boyunca), cooldown dolumunda `Closed` (taze şans — ardışık sayaç sıfır).
//! P0'da half-open prob sayımı yoktur (docs/04 §5'in tam breaker'ı Phase 2).

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::Duration;

use crate::failure::FailureClass;

/// Skor ağırlıkları ve breaker eşiklerini taşıyan yapı.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HealthConfig {
    /// Bu kadar ardışık hata breaker'ı açar.
    pub open_after_failures: u32,
    /// Breaker açık kalma süresi.
    pub cooldown: Duration,
    /// Latency cezasının sıfırdan başladığı hedef gecikme.
    pub target_latency: Duration,
}

impl Default for HealthConfig {
    fn default() -> Self {
        Self {
            open_after_failures: 5,
            cooldown: Duration::from_secs(30),
            target_latency: Duration::from_millis(3000),
        }
    }
}

/// Bir provider için kısa vadeli sağlık anlık görüntüsü.
#[derive(Debug, Clone, Copy, PartialEq)]
struct HealthEntry {
    attempts: u64,
    failures: u64,
    timeouts: u64,
    ewma_latency_ms: f64,
    latency_samples: u64,
    consecutive_failures: u32,
    breaker_open_until: Option<std::time::Instant>,
}

impl Default for HealthEntry {
    fn default() -> Self {
        Self {
            attempts: 0,
            failures: 0,
            timeouts: 0,
            ewma_latency_ms: 0.0,
            latency_samples: 0,
            consecutive_failures: 0,
            breaker_open_until: None,
        }
    }
}

const EWMA_ALPHA: f64 = 0.2;

/// Router'in admission kararı: hedefe istek gönderilsin mi?
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Admission {
    /// İstek gönderilebilir.
    Allowed,
    /// Breaker açık — hedef soğuma süresinde.
    Cooloff,
}

/// Provider adına göre sağlık durumu tutan takipçi.
#[derive(Debug)]
pub struct HealthTracker {
    entries: Mutex<HashMap<String, HealthEntry>>,
    config: HealthConfig,
}

impl HealthTracker {
    /// Varsayılan config ile takipçi kurar.
    #[must_use]
    pub fn new() -> Self {
        Self::with_config(HealthConfig::default())
    }

    /// Özel config ile takipçi kurar.
    #[must_use]
    pub fn with_config(config: HealthConfig) -> Self {
        Self {
            entries: Mutex::new(HashMap::new()),
            config,
        }
    }

    /// Başarılı çağrı kaydı: latency EWMA'ya işlenir, ardışık hata sayacı
    /// ve breaker sıfırlanır.
    pub fn record_success(&self, provider: &str, latency: Duration) {
        let mut entries = self.lock();
        let entry = entries.entry(provider.to_string()).or_default();
        entry.attempts = entry.attempts.saturating_add(1);
        entry.consecutive_failures = 0;
        entry.breaker_open_until = None;
        let latency_ms = latency.as_secs_f64() * 1000.0;
        entry.ewma_latency_ms = if entry.latency_samples == 0 {
            latency_ms
        } else {
            EWMA_ALPHA * latency_ms + (1.0 - EWMA_ALPHA) * entry.ewma_latency_ms
        };
        entry.latency_samples = entry.latency_samples.saturating_add(1);
    }

    /// Başarısız çağrı kaydı: sınıfa göre sayılır; ardışık hata eşiği
    /// aşılırsa breaker açılır.
    pub fn record_failure(&self, provider: &str, class: FailureClass) {
        let config = self.config;
        let mut entries = self.lock();
        let entry = entries.entry(provider.to_string()).or_default();
        entry.attempts = entry.attempts.saturating_add(1);
        entry.failures = entry.failures.saturating_add(1);
        if class == FailureClass::Timeout {
            entry.timeouts = entry.timeouts.saturating_add(1);
        }
        entry.consecutive_failures = entry.consecutive_failures.saturating_add(1);
        if entry.consecutive_failures >= config.open_after_failures {
            entry.breaker_open_until =
                Some(std::time::Instant::now() + config.cooldown);
        }
    }

    /// `[0,1]` sağlık skoru; örnek yoksa 1.0.
    #[must_use]
    pub fn score(&self, provider: &str) -> f32 {
        let entries = self.lock();
        let Some(entry) = entries.get(provider) else {
            return 1.0;
        };
        if entry.attempts == 0 {
            return 1.0;
        }
        let error_ratio = entry.failures as f64 / entry.attempts as f64;
        let timeout_ratio = entry.timeouts as f64 / entry.attempts as f64;
        let target_ms = self.config.target_latency.as_secs_f64() * 1000.0;
        let latency_penalty = if target_ms > 0.0 && entry.latency_samples > 0 {
            ((entry.ewma_latency_ms - target_ms) / target_ms).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let score = 1.0 - (0.5 * error_ratio + 0.3 * timeout_ratio + 0.2 * latency_penalty);
        score.clamp(0.0, 1.0) as f32
    }

    /// EWMA latency; hiç latency örneği yoksa `None`.
    #[must_use]
    pub fn latency(&self, provider: &str) -> Option<Duration> {
        let entries = self.lock();
        let entry = entries.get(provider)?;
        if entry.latency_samples == 0 {
            None
        } else {
            Some(Duration::from_secs_f64(entry.ewma_latency_ms / 1000.0))
        }
    }

    /// Breaker perspektifinden hedefe istek gönderilebilir mi?
    /// Cooldown dolduysa breaker Closed'a döner (taze şans).
    #[must_use]
    pub fn admission(&self, provider: &str) -> Admission {
        let mut entries = self.lock();
        let Some(entry) = entries.get_mut(provider) else {
            return Admission::Allowed;
        };
        match entry.breaker_open_until {
            Some(until) if std::time::Instant::now() < until => Admission::Cooloff,
            _ => {
                // Süre doldu ya da hiç açılmadı: taze şans.
                if entry.breaker_open_until.is_some() {
                    entry.breaker_open_until = None;
                    entry.consecutive_failures = 0;
                }
                Admission::Allowed
            }
        }
    }

    /// Provider'ın tüm sağlık kaydını sıfırlar (test/diagnostik).
    pub fn reset(&self, provider: &str) {
        self.lock().remove(provider);
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<String, HealthEntry>> {
        self.entries
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

impl Default for HealthTracker {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    #[test]
    fn unknown_providers_score_perfect() {
        let tracker = HealthTracker::new();
        assert_eq!(tracker.score("bilinmeyen"), 1.0);
        assert_eq!(tracker.admission("bilinmeyen"), Admission::Allowed);
        assert!(tracker.latency("bilinmeyen").is_none());
    }

    #[test]
    fn failure_drops_score_below_one() {
        let tracker = HealthTracker::new();
        tracker.record_success("a", Duration::from_millis(10));
        let before = tracker.score("a");
        tracker.record_failure("a", FailureClass::Server);
        let after = tracker.score("a");
        assert_eq!(before, 1.0);
        assert!(after < 1.0, "hata sonrası skor düşmeli: {after}");
        assert!(after > 0.0);
    }

    #[test]
    fn consecutive_successes_recover_score() {
        let tracker = HealthTracker::new();
        for _ in 0..5 {
            tracker.record_failure("a", FailureClass::Network);
        }
        let worst = tracker.score("a");
        for _ in 0..10 {
            tracker.record_success("a", Duration::from_millis(5));
        }
        let recovered = tracker.score("a");
        assert!(recovered > worst, "başarılar skoru toparlamalı");
    }

    #[test]
    fn ewma_latency_smooths_samples_and_ranks() {
        let tracker = HealthTracker::new();
        tracker.record_success("fast", Duration::from_millis(20));
        tracker.record_success("fast", Duration::from_millis(40));
        tracker.record_success("slow", Duration::from_millis(1000));
        let fast = tracker.latency("fast").unwrap();
        let slow = tracker.latency("slow").unwrap();
        // EWMA: son örneğe yakın ama öncekilerle harmanlı.
        assert!(fast > Duration::from_millis(20) && fast < Duration::from_millis(40));
        assert!(slow > fast);
    }

    #[test]
    fn breaker_opens_after_consecutive_failures_and_cools_off() {
        let tracker = HealthTracker::with_config(HealthConfig {
            open_after_failures: 2,
            cooldown: Duration::from_secs(60),
            ..HealthConfig::default()
        });
        tracker.record_failure("a", FailureClass::Server);
        assert_eq!(tracker.admission("a"), Admission::Allowed);
        tracker.record_failure("a", FailureClass::Server);
        assert_eq!(tracker.admission("a"), Admission::Cooloff);
        // Açıkken skor düşer.
        assert!(tracker.score("a") < 1.0);
        // Reset taze şans verir (cooldown beklemeksizin — test/diagnostik).
        tracker.reset("a");
        assert_eq!(tracker.admission("a"), Admission::Allowed);
        assert_eq!(tracker.score("a"), 1.0);
    }

    #[test]
    fn timeout_failures_feed_the_timeout_ratio() {
        let tracker = HealthTracker::new();
        tracker.record_failure("a", FailureClass::Timeout);
        tracker.record_failure("a", FailureClass::Server);
        // timeout_oranı 0.5 + hata_oranı 1.0 → skor alt sınıra iner.
        assert!(tracker.score("a") < 0.4);
    }
}
