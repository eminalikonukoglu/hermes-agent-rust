//! Hız sınırı + teslim takibi saran güvenilir gönderici.
//!
//! Bileşim: [`OutboundSender`](crate::sender::OutboundSender) transport'un
//! etrafına —
//! 1. kanal başına [`TokenBucket`](crate::rate_limit::TokenBucket) hak kontrolü,
//! 2. hata/429'da [`DeliveryTracker`] kaydı + üstel backoff,
//! 3. [`flush_due`] ile vadesi gelen retry'ları yeniden deneme.
//!
//! Bloklama yok: token yoksa `RateLimited` hatası ile döner ve retry
//! tracker'a yazılır; periyodik `flush_due` görevi yeniler. Bekletme/ semaphore
//! kararı runtime katmanının işidir.

use std::sync::{Arc, Mutex};

use async_trait::async_trait;

use crate::delivery::{DeliveryId, DeliveryTracker, RetryPolicy};
use crate::error::GatewayError;
use crate::message::OutgoingMessage;
use crate::rate_limit::{ChannelRateLimiter, TokenBucket};
use crate::sender::{DeliveryReceipt, OutboundSender};
use crate::util::now_unix_ms;

/// Retry sonucu: kimlik + sonuç ikilisi.
#[derive(Debug)]
pub struct FlushOutcome {
    /// Retry edilen kayıt.
    pub id: DeliveryId,
    /// Sonuç.
    pub outcome: Result<DeliveryReceipt, GatewayError>,
}

/// Güvenilir gönderici.
pub struct ReliableOutboundSender {
    inner: Arc<dyn OutboundSender>,
    limiter: Mutex<ChannelRateLimiter>,
    tracker: Mutex<DeliveryTracker>,
    /// 429 gövdesi `Retry-After` vermezse kullanılan varsayım (ms).
    default_retry_after_ms: u64,
}

impl std::fmt::Debug for ReliableOutboundSender {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // dyn sender/trait nesneleri Debug olmadığından kimlik alanları yazılır.
        f.debug_struct("ReliableOutboundSender")
            .field("channel", &self.inner.channel())
            .field("default_retry_after_ms", &self.default_retry_after_ms)
            .finish()
    }
}

impl ReliableOutboundSender {
    /// Yeni sarmalayıcı.
    #[must_use]
    pub fn new(
        inner: Arc<dyn OutboundSender>,
        default_bucket: TokenBucket,
        policy: RetryPolicy,
    ) -> Self {
        Self {
            inner,
            limiter: Mutex::new(ChannelRateLimiter::with_default_bucket(default_bucket)),
            tracker: Mutex::new(DeliveryTracker::new(policy)),
            default_retry_after_ms: 1_000,
        }
    }

    /// Kanala özel bucket atar (builder zinciri).
    #[must_use]
    pub fn with_bucket(self, channel: impl Into<String>, bucket: TokenBucket) -> Self {
        let channel = channel.into();
        if let Ok(mut limiter) = self.limiter.lock() {
            limiter.set_bucket(channel, bucket);
        }
        self
    }

    /// Tracker erişimi (izleme/raporlama için).
    #[must_use]
    pub fn tracker_lock(&self) -> &Mutex<DeliveryTracker> {
        &self.tracker
    }

    /// Bir mesajı hız sınırından geçirip yollar; hata tracker'a yazılır.
    ///
    /// # Hatalar
    /// * [`GatewayError::RateLimited`] — bucket'ta hak yok ya da sunucu 429,
    /// * transport/hat —[`OutboundSender::send`] sınıflandırması.
    pub async fn send(&self, message: OutgoingMessage) -> Result<DeliveryReceipt, GatewayError> {
        self.send_inner(message).await
    }

    /// Gönderim mantığının gövdesi (inherent `send` ile trait yüzeyi aynı
    /// yolu çağırır; isim çakışmasında özyineleme riski yoktur).
    async fn send_inner(&self, message: OutgoingMessage) -> Result<DeliveryReceipt, GatewayError> {
        let channel = self.inner.channel().to_owned();
        let now = now_unix_ms();

        // 1) Hız sınırı (bloklama yok).
        if let Ok(mut limiter) = self.limiter.lock()
            && let crate::rate_limit::RateDecision::Limited { retry_after_ms } =
                limiter.acquire_at(&channel, now, 1.0)
        {
            self.track_new_failure(
                &message,
                now,
                "hız sınırı: token yok".to_owned(),
                Some(retry_after_ms),
            );
            return Err(GatewayError::RateLimited { retry_after_ms });
        }

        // 2) Gönderim. Başarı yolundaki klon maliyeti kabul edilir: send
        // owned sözleşmelidir ve tracker mesajı yalnız hata yolunda tutar.
        match self.inner.send(message.clone()).await {
            Ok(receipt) => Ok(receipt),
            Err(error) => {
                // Yalnız 429 sunucu bildirimi backoff'u baskın kılar; diğer
                // hatalar tracker'ın kendi üstel ladder'ını izler.
                let rate_after = error.retry_after().map(|d| d.as_millis() as u64);
                self.track_new_failure(&message, now, error.to_string(), rate_after);
                Err(error)
            }
        }
    }

    /// Yeni kayıt açıp ilk hatayı işler.
    fn track_new_failure(
        &self,
        message: &OutgoingMessage,
        now: u64,
        reason: String,
        rate_retry_after_ms: Option<u64>,
    ) {
        if let Ok(mut tracker) = self.tracker.lock() {
            let id = tracker.enqueue(message.clone(), now);
            tracker.record_failure(id, now, reason, rate_retry_after_ms);
        }
    }

    /// Vadesi gelen retry'ları yeniden dener; sonuç listesini döndürür.
    ///
    /// `now_ms` çağıranın saatinden gelir (testlerde sentetik, üretimde
    /// [`crate::util::now_unix_ms`]). Mutex'ler await boyunca tutulmaz:
    /// kilit altında yalnız kopyalama/outcome-yazma yapılır.
    pub async fn flush_due(&self, now_ms: u64) -> Vec<FlushOutcome> {
        let due: Vec<crate::delivery::DeliveryRecord> = match self.tracker.lock() {
            Ok(tracker) => tracker.due(now_ms),
            Err(_) => Vec::new(),
        };

        let mut outcomes = Vec::with_capacity(due.len());
        for record in due {
            let outcome = self.inner.send(record.message.clone()).await;
            if let Ok(mut tracker) = self.tracker.lock() {
                match &outcome {
                    Ok(_) => {
                        tracker.record_sent(record.id, now_ms);
                    }
                    Err(error) => {
                        let rate_after = error.retry_after().map(|d| d.as_millis() as u64);
                        tracker.record_failure(record.id, now_ms, error.to_string(), rate_after);
                    }
                }
            }
            outcomes.push(FlushOutcome {
                id: record.id,
                outcome,
            });
        }
        outcomes
    }

    /// Tracker'da hâlâ `Pending` olan kayıt sayısı.
    #[must_use]
    pub fn pending_count(&self) -> usize {
        match self.tracker.lock() {
            Ok(tracker) => tracker.stats().0,
            Err(_) => 0,
        }
    }
}

/// [`OutboundSender`] yüzeyi: güvenilir sarmalayıcı, transport göndericisinin
/// girdiği her yere (`Arc<dyn OutboundSender>`) doğrudan takılabilir.
/// Kanal adı iç sarmalayıcıdan ([`OutboundSender::channel`]) gelir.
#[async_trait]
impl OutboundSender for ReliableOutboundSender {
    fn channel(&self) -> &str {
        self.inner.channel()
    }

    async fn send(&self, message: OutgoingMessage) -> Result<DeliveryReceipt, GatewayError> {
        // Inherent gövdeye delege; trait yüzeyi ile aynı davranış.
        self.send_inner(message).await
    }
}
