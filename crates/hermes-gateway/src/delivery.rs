//! Teslim takibi: Pending/Sent/Failed + üstel backoff retry kuyruğu.
//!
//! PLAN §11 "Retry ve delivery tracking". Saat bağımsız çekirdek: mutasyonlar
//! `now_ms` alır (üretim: [`crate::util::now_unix_ms`], test: sentetik).
//! `due` en az-bir-kez (at-least-once) semantiği verir: kayıt `Pending`
//! kalır, gönderici sonucu [`DeliveryTracker::record_sent`] /
//! [`record_failure`](DeliveryTracker::record_failure) ile bildirmediğinde
//! vadesi yeniden dolar — çift gönderim riski v0'da kabul edilir ve
//! belgelenir (idempotency anahtarları Phase 3 işidir).

use std::collections::BTreeMap;

use serde::Serialize;

use crate::message::OutgoingMessage;

/// Teslim kaydı kimliği (tracker scope'unda artan sayaç).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
pub struct DeliveryId(pub u64);

/// Kayıt durumu.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub enum DeliveryStatus {
    /// Gönderim bekliyor (ilk deneme ya da planlanmış retry).
    Pending,
    /// Teslim edildi.
    Sent,
    /// Tüm denemeler tükendi.
    Failed {
        /// Son hatanın kısa açıklaması.
        reason: String,
    },
}

/// Tek giden mesajın takip kaydı.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct DeliveryRecord {
    /// Tracker içi kimlik.
    pub id: DeliveryId,
    /// Takip edilen mesaj.
    pub message: OutgoingMessage,
    /// Durum.
    pub status: DeliveryStatus,
    /// Bugüne kadarki BAŞARISIZ deneme sayısı (başarılı gönderim sayılmaz).
    pub attempts: u32,
    /// Bir sonraki denemenin planlandığı an (UNIX ms; yalnız Pending'de `Some`).
    pub next_retry_ms: Option<u64>,
    /// Son hata açıklaması (başarısızlıklarda dolar).
    pub last_error: Option<String>,
}

/// Retry politikası.
#[derive(Debug, Clone, PartialEq)]
pub struct RetryPolicy {
    /// Maksimum deneme (ilk dahil); aşılınca kayıt `Failed` olur.
    pub max_attempts: u32,
    /// İlk backoff süresi (ms).
    pub base_backoff_ms: u64,
    /// Backoff tavanı (ms).
    pub max_backoff_ms: u64,
}

impl Default for RetryPolicy {
    /// 5 deneme, 500 ms taban, 60 sn tavan.
    fn default() -> Self {
        Self {
            max_attempts: 5,
            base_backoff_ms: 500,
            max_backoff_ms: 60_000,
        }
    }
}

/// `attempt` (1-tabanlı) için backoff: `min(base << (attempt-1), max)`.
///
/// Shift taşması `checked_shl` ile korunur — taşınan büyüklükler tavana
/// takılır.
#[must_use]
pub fn backoff_ms(policy: &RetryPolicy, attempt: u32) -> u64 {
    if attempt == 0 {
        return policy.base_backoff_ms;
    }
    let exponent = attempt.saturating_sub(1);
    let shifted = match u64::checked_shl(policy.base_backoff_ms, exponent) {
        Some(value) => value,
        None => return policy.max_backoff_ms,
    };
    shifted.min(policy.max_backoff_ms)
}

/// [`DeliveryTracker::record_failure`] sonucu.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum RetryOutcome {
    /// Yeniden deneme planlandı.
    Retrying {
        /// Planlanan an (UNIX ms).
        next_retry_ms: u64,
    },
    /// Denemeler tükendi; kayıt `Failed`.
    Exhausted,
}

/// Giden mesajların teslim defteri.
#[derive(Debug)]
pub struct DeliveryTracker {
    policy: RetryPolicy,
    next_id: u64,
    records: BTreeMap<u64, DeliveryRecord>,
}

impl DeliveryTracker {
    /// Yeni defter.
    #[must_use]
    pub fn new(policy: RetryPolicy) -> Self {
        Self {
            policy,
            next_id: 1,
            records: BTreeMap::new(),
        }
    }

    /// Politika.
    #[must_use]
    pub fn policy(&self) -> &RetryPolicy {
        &self.policy
    }

    /// Mesajı defterde hemen-vadesi-gelen `Pending` kayıt olarak açar.
    pub fn enqueue(&mut self, message: OutgoingMessage, now_ms: u64) -> DeliveryId {
        let id = DeliveryId(self.next_id);
        self.next_id += 1;
        self.records.insert(
            id.0,
            DeliveryRecord {
                id,
                message,
                status: DeliveryStatus::Pending,
                attempts: 0,
                next_retry_ms: Some(now_ms),
                last_error: None,
            },
        );
        id
    }

    /// Gönderimi başarıya bağlar (`Sent`); kayıt yoksa `false`.
    pub fn record_sent(&mut self, id: DeliveryId, _now_ms: u64) -> bool {
        match self.records.get_mut(&id.0) {
            Some(record) if record.status == DeliveryStatus::Pending => {
                record.status = DeliveryStatus::Sent;
                record.next_retry_ms = None;
                true
            }
            _ => false,
        }
    }

    /// Gönderimi hata ile bağlar: backoff planlar ya da denemeleri bitirir.
    ///
    /// `rate_retry_after_ms` — sunucu 429 bildirimi (GÖRELİ ms) verirse
    /// backoff hedefi onunla baskınlaştırılır:
    /// `next = max(now + backoff, now + hint)`.
    pub fn record_failure(
        &mut self,
        id: DeliveryId,
        now_ms: u64,
        reason: String,
        rate_retry_after_ms: Option<u64>,
    ) -> RetryOutcome {
        let Some(record) = self.records.get_mut(&id.0) else {
            return RetryOutcome::Exhausted;
        };
        if record.status != DeliveryStatus::Pending {
            return RetryOutcome::Exhausted;
        }
        record.attempts += 1;
        record.last_error = Some(reason);

        if record.attempts >= self.policy.max_attempts {
            let reason = record.last_error.clone().unwrap_or_default();
            record.status = DeliveryStatus::Failed { reason };
            record.next_retry_ms = None;
            return RetryOutcome::Exhausted;
        }

        let scheduled = now_ms.saturating_add(backoff_ms(&self.policy, record.attempts));
        let scheduled = rate_retry_after_ms
            .map_or(scheduled, |hint| scheduled.max(now_ms.saturating_add(hint)));
        record.next_retry_ms = Some(scheduled);
        RetryOutcome::Retrying {
            next_retry_ms: scheduled,
        }
    }

    /// Vadesi gelen (`Pending` + `next_retry_ms <= now`) kayıtların kopyaları,
    /// plan sırasına göre.
    ///
    /// Kayıtlar outcome bildirilene dek `Pending`/due kalır (at-least-once).
    #[must_use]
    pub fn due(&self, now_ms: u64) -> Vec<DeliveryRecord> {
        self.records
            .values()
            .filter(|record| {
                record.status == DeliveryStatus::Pending
                    && record.next_retry_ms.is_some_and(|due| due <= now_ms)
            })
            .cloned()
            .collect()
    }

    /// Kimliğe göre kayıt.
    #[must_use]
    pub fn get(&self, id: DeliveryId) -> Option<&DeliveryRecord> {
        self.records.get(&id.0)
    }

    /// Toplam kayıt sayısı.
    #[must_use]
    pub fn len(&self) -> usize {
        self.records.len()
    }

    /// Defter boş mu?
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.records.is_empty()
    }

    /// Tüm kayıtların kopyası (izleme/raporlama; plan sırasına göre).
    #[must_use]
    pub fn records(&self) -> Vec<DeliveryRecord> {
        self.records.values().cloned().collect()
    }

    /// Durum kırılımı: `(pending, sent, failed)`.
    #[must_use]
    pub fn stats(&self) -> (usize, usize, usize) {
        let mut pending = 0;
        let mut sent = 0;
        let mut failed = 0;
        for record in self.records.values() {
            match record.status {
                DeliveryStatus::Pending => pending += 1,
                DeliveryStatus::Sent => sent += 1,
                DeliveryStatus::Failed { .. } => failed += 1,
            }
        }
        (pending, sent, failed)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    fn message(text: &str) -> OutgoingMessage {
        OutgoingMessage::new("telegram", "42", text)
    }

    fn policy() -> RetryPolicy {
        RetryPolicy {
            max_attempts: 3,
            base_backoff_ms: 100,
            max_backoff_ms: 1_000,
        }
    }

    #[test]
    fn enqueue_then_sent_transitions() {
        let mut tracker = DeliveryTracker::new(policy());
        let id = tracker.enqueue(message("merhaba"), 1_000);
        assert_eq!(tracker.due(1_000).len(), 1);
        assert!(tracker.record_sent(id, 1_100));
        assert_eq!(tracker.stats(), (0, 1, 0));
        assert_eq!(tracker.due(2_000), Vec::new());
        // Sent kayıt yeniden başarısızlığa bağlanamaz.
        assert_eq!(
            tracker.record_failure(id, 1_200, "geç".into(), None),
            RetryOutcome::Exhausted
        );
    }

    #[test]
    fn failure_schedules_exponential_backoff_and_gives_up() {
        let mut tracker = DeliveryTracker::new(policy());
        let id = tracker.enqueue(message("m"), 0);

        assert_eq!(
            tracker.record_failure(id, 0, "hata1".into(), None),
            RetryOutcome::Retrying { next_retry_ms: 100 }
        );
        assert_eq!(
            tracker.record_failure(id, 100, "hata2".into(), None),
            RetryOutcome::Retrying { next_retry_ms: 300 }
        );
        // 3. deneme → tükendi.
        assert_eq!(
            tracker.record_failure(id, 300, "hata3".into(), None),
            RetryOutcome::Exhausted
        );
        let record = tracker.get(id).unwrap();
        assert_eq!(
            record.status,
            DeliveryStatus::Failed {
                reason: "hata3".into()
            }
        );
        assert_eq!(record.attempts, 3);
        assert_eq!(tracker.stats(), (0, 0, 1));
    }

    #[test]
    fn rate_limit_hint_dominates_backoff() {
        let mut tracker = DeliveryTracker::new(policy());
        let id = tracker.enqueue(message("m"), 0);
        assert_eq!(
            tracker.record_failure(id, 0, "429".into(), Some(5_000)),
            RetryOutcome::Retrying {
                next_retry_ms: 5_000
            }
        );
    }

    #[test]
    fn due_returns_only_pending_before_deadline() {
        let mut tracker = DeliveryTracker::new(policy());
        let early = tracker.enqueue(message("erken"), 0);
        let late = tracker.enqueue(message("geç"), 10_000);

        let due = tracker.due(5_000);
        assert_eq!(due.len(), 1);
        assert_eq!(due[0].id, early);

        assert!(tracker.due(9_999).iter().all(|record| record.id != late));
        assert_eq!(tracker.due(10_000).len(), 2);

        // Outcome bildirilmediği için erken kayıt hâlâ due (at-least-once).
        assert_eq!(tracker.due(0).len(), 1);
    }

    #[test]
    fn backoff_formula_saturates_at_max() {
        let policy = RetryPolicy {
            max_attempts: 99,
            base_backoff_ms: 500,
            max_backoff_ms: 8_000,
        };
        assert_eq!(backoff_ms(&policy, 1), 500);
        assert_eq!(backoff_ms(&policy, 2), 1_000);
        assert_eq!(backoff_ms(&policy, 5), 8_000);
        // Shift taşması: tavanda takılır (asla aşırı büyümez).
        assert_eq!(backoff_ms(&policy, 90), 8_000);
    }

    #[test]
    fn unknown_ids_report_exhausted() {
        let mut tracker = DeliveryTracker::new(policy());
        assert!(!tracker.record_sent(DeliveryId(99), 0));
        assert_eq!(
            tracker.record_failure(DeliveryId(99), 0, "yok".into(), None),
            RetryOutcome::Exhausted
        );
        assert!(tracker.is_empty());
    }
}
