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

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;

use crate::delivery::{DeliveryId, DeliveryTracker, RetryPolicy};
use crate::error::GatewayError;
use crate::message::OutgoingMessage;
use crate::rate_limit::{ChannelRateLimiter, TokenBucket};
use crate::sender::{DeliveryReceipt, OutboundSender};
use crate::util::now_unix_ms;

/// Makbuz önbelleği tavanı: idempotency anahtarlı teslimlerin receipt'leri
/// burada yaşar; en eski FIFO düşer (bellek üst sınırı sabittir).
const RECEIPT_CACHE_CAPACITY: usize = 4_096;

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
    /// idempotency anahtarı → teslim makbuzu (Phase 4/J): aynı anahtarın
    /// yeniden gönderimi platforma gitmez, kayıtlı makbuz döner.
    receipts: Mutex<ReceiptCache>,
    /// 429 gövdesi `Retry-After` vermezse kullanılan varsayım (ms).
    default_retry_after_ms: u64,
}

/// Anahtarlı makbuz defteri: `map` + FIFO sıra; kapasite taşınca en eski
/// düşer.
#[derive(Debug, Default)]
struct ReceiptCache {
    map: HashMap<String, DeliveryReceipt>,
    order: VecDeque<String>,
}

impl ReceiptCache {
    /// Makbuz kaydeder (varsa üzerine yazar); kapasiteyi korur.
    fn insert(&mut self, key: String, receipt: DeliveryReceipt) {
        if self.map.insert(key.clone(), receipt).is_none() {
            self.order.push_back(key.clone());
        }
        while self.order.len() > RECEIPT_CACHE_CAPACITY {
            if let Some(oldest) = self.order.pop_front() {
                self.map.remove(&oldest);
            }
        }
    }

    /// Kayıtlı makbuz (kopya; defter değişmez).
    fn get(&self, key: &str) -> Option<DeliveryReceipt> {
        self.map.get(key).cloned()
    }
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
            receipts: Mutex::new(ReceiptCache::default()),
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
        // 0) İdempotency ön kapısı: aynı anahtarın makbuzu kayıtlıysa
        //    platforma DOKUNMA — kayıtlı makbuz döner (çifte-gönderim yok;
        //    hız sınırı da tüketilmez).
        if let Some(key) = message.idempotency_key.as_deref()
            && let Ok(cache) = self.receipts.lock()
            && let Some(receipt) = cache.get(key)
        {
            tracing::debug!(key, "idempotency: kayıtlı makbuz döndürüldü");
            return Ok(receipt);
        }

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
        //    owned sözleşmelidir ve tracker mesajı yalnız hata yolunda tutar.
        match self.inner.send(message.clone()).await {
            Ok(receipt) => {
                // Başarı makbuzu anahtarla saklanır (yeniden gönderimde
                // platforma dokunmamak için).
                if let Some(key) = message.idempotency_key
                    && let Ok(mut cache) = self.receipts.lock()
                {
                    cache.insert(key, receipt.clone());
                }
                Ok(receipt)
            }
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
    ///
    /// İdempotency birleşimi: kaydın anahtarı makbuz önbelleğinde kayıtlıysa
    /// (retry sırasında başka bir `send` aynı anahtarla başarılı olmuşsa)
    /// yeniden GÖNDERİLMEDEN `record_sent` işaretlenir ve önbellekteki
    /// makbuz sonuç olarak döner — çifte-gönderim kapanır.
    pub async fn flush_due(&self, now_ms: u64) -> Vec<FlushOutcome> {
        let due: Vec<crate::delivery::DeliveryRecord> = match self.tracker.lock() {
            Ok(tracker) => tracker.due(now_ms),
            Err(_) => Vec::new(),
        };

        let mut outcomes = Vec::with_capacity(due.len());
        for record in due {
            // Önbellekte makbuz varsa: gönderim yok, hemen kapanış.
            if let Some(key) = record.message.idempotency_key.as_deref()
                && let Ok(cache) = self.receipts.lock()
                && let Some(receipt) = cache.get(key)
            {
                if let Ok(mut tracker) = self.tracker.lock() {
                    tracker.record_sent(record.id, now_ms);
                }
                tracing::debug!(key, "idempotency: retry önbellekten kapandı");
                outcomes.push(FlushOutcome {
                    id: record.id,
                    outcome: Ok(receipt),
                });
                continue;
            }

            let outcome = self.inner.send(record.message.clone()).await;
            if let Ok(mut tracker) = self.tracker.lock() {
                match &outcome {
                    Ok(receipt) => {
                        tracker.record_sent(record.id, now_ms);
                        // Başarı makbuzunu anahtarla sakla (bir sonraki
                        // aynı-anahtar denemesi platforma gitmesin).
                        if let Some(key) = record.message.idempotency_key
                            && let Ok(mut cache) = self.receipts.lock()
                        {
                            cache.insert(key, receipt.clone());
                        }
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
