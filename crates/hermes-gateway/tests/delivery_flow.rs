//! Teslim akışı: hız sınırı + DeliveryTracker + ReliableOutboundSender.
//!
//! Kaplanan senaryolar:
//! * başarılı ilk gönderim tracker'a kayıt bırakmaz,
//! * geçici hata → retry planlanır → `flush_due` yeniden dener → Sent,
//! * 429 → sunucu bildirimi backoff'u baskın kılar,
//! * hız sınırı bucket'ı tokken hata + tracker kaydı,
//! * denemeler tükenir → Failed,
//! * kanal-özel bucket izolasyonu.
//!
//! Zaman: kısa gerçek bekleme (100–300 ms backoff'lar) + sentetik `now_ms`
//! flush parametresi; determinizm için bucket'lar `per_minute = 0` ile
//! donuklaştırılır (refill yok).

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use async_trait::async_trait;

use hermes_gateway::{
    DeliveryReceipt, DeliveryStatus, GatewayError, OutboundSender, OutgoingMessage,
    ReliableOutboundSender, RetryPolicy, TokenBucket, now_unix_ms,
};

/// Programlanabilir sahte gönderici.
struct FlakySender {
    channel_name: String,
    /// Sıradaki davranışlar: Some(status) → hata, None → başarı; bittiğinde başarı.
    script: std::sync::Mutex<Vec<Option<u16>>>,
    calls: AtomicUsize,
}

impl FlakySender {
    fn new(channel: &str, script: Vec<Option<u16>>) -> Arc<Self> {
        Arc::new(Self {
            channel_name: channel.to_owned(),
            script: std::sync::Mutex::new(script),
            calls: AtomicUsize::new(0),
        })
    }
}

#[async_trait]
impl OutboundSender for FlakySender {
    fn channel(&self) -> &str {
        &self.channel_name
    }

    async fn send(&self, _message: OutgoingMessage) -> Result<DeliveryReceipt, GatewayError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let next = match self.script.lock() {
            Ok(mut script) if !script.is_empty() => script.remove(0),
            _ => None,
        };
        match next {
            Some(429) => Err(GatewayError::RateLimited {
                retry_after_ms: 5_000,
            }),
            Some(status) => Err(GatewayError::Http {
                status,
                message: "fail".into(),
            }),
            None => Ok(DeliveryReceipt {
                message_id: Some("ok".into()),
                sent_at_ms: now_unix_ms(),
            }),
        }
    }
}

/// Üç deneme, 100 ms taban, 1 sn tavan.
const POLICY: RetryPolicy = RetryPolicy {
    max_attempts: 3,
    base_backoff_ms: 100,
    max_backoff_ms: 1_000,
};

fn reliable(sender: Arc<dyn OutboundSender>) -> ReliableOutboundSender {
    // Refill'siz bucket: her test kendi kapasitesini kurar.
    ReliableOutboundSender::new(sender, TokenBucket::new(10, 0.0), POLICY)
}

fn message(text: &str) -> OutgoingMessage {
    OutgoingMessage::new("telegram", "42", text)
}

#[tokio::test]
async fn first_success_leaves_no_pending_records() {
    let sender = FlakySender::new("telegram", vec![]);
    let reliable = reliable(sender.clone());

    let receipt = reliable.send(message("merhaba")).await.unwrap();
    assert_eq!(receipt.message_id.as_deref(), Some("ok"));
    assert_eq!(reliable.pending_count(), 0);
    assert_eq!(sender.calls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn transient_failure_schedules_retry_then_flush_succeeds() {
    let sender = FlakySender::new("telegram", vec![Some(503)]);
    let reliable = reliable(sender.clone());

    // İlk deneme başarısız → tracker'da Pending kayıt (+100 ms backoff).
    assert!(reliable.send(message("bir")).await.is_err());
    assert_eq!(reliable.pending_count(), 1);
    assert_eq!(sender.calls.load(Ordering::SeqCst), 1);

    // Backoff dolmadan flush: henüz due değil → boş.
    assert!(reliable.flush_due(now_unix_ms()).await.is_empty());

    // Backoff sonrası flush: retry başarılı.
    tokio::time::sleep(Duration::from_millis(150)).await;
    let outcomes = reliable.flush_due(now_unix_ms()).await;
    assert_eq!(outcomes.len(), 1);
    assert!(outcomes[0].outcome.is_ok());

    let tracker = reliable.tracker_lock().lock().unwrap();
    let record = tracker.get(outcomes[0].id).unwrap();
    assert_eq!(record.status, DeliveryStatus::Sent);
    // attempts = başarısız denemeler (1); başarılı retry sayılmaz.
    assert_eq!(record.attempts, 1);
    drop(tracker); // std::sync::Mutex yeniden girişsizdir: pending_count önce bırakılmalı.
    assert_eq!(reliable.pending_count(), 0);
    assert_eq!(sender.calls.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn server_rate_limit_hint_dominates_schedule() {
    let sender = FlakySender::new("telegram", vec![Some(429)]);
    let reliable = reliable(sender);

    let error = reliable.send(message("selam")).await.unwrap_err();
    assert_eq!(error.retry_after(), Some(Duration::from_millis(5_000)));

    let sent_at = now_unix_ms();
    let tracker = reliable.tracker_lock().lock().unwrap();
    let record = tracker.due(sent_at + 4_000).first().cloned();
    assert!(record.is_none(), "4 sn sonra hâlâ due olmamalı (hint 5 sn)");
    let record = tracker.due(sent_at + 5_100).first().cloned();
    assert!(record.is_some(), "5.1 sn sonra due olmalı");
}

#[tokio::test]
async fn empty_bucket_yields_rate_limited_and_tracks() {
    // 1 token, refill yok: ilk istek hakkı bitirir, ikinci sınırlanır.
    let sender = FlakySender::new("telegram", vec![None]);
    let reliable = ReliableOutboundSender::new(sender.clone(), TokenBucket::new(1, 0.0), POLICY);

    assert!(reliable.send(message("bir")).await.is_ok());
    let error = reliable.send(message("iki")).await.unwrap_err();
    assert!(matches!(error, GatewayError::RateLimited { .. }));
    assert_eq!(
        reliable.pending_count(),
        1,
        "sınırlanan istek tracker'a düştü"
    );
    assert_eq!(sender.calls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn attempts_exhaust_into_failed_record() {
    // Hep-hata script'i: ilk deneme + 2 retry = 3 deneme → Failed.
    let sender = FlakySender::new("telegram", vec![Some(503), Some(503), Some(503)]);
    let reliable = reliable(sender.clone());

    assert!(reliable.send(message("m")).await.is_err());

    tokio::time::sleep(Duration::from_millis(120)).await; // backoff-1 (100 ms)
    assert_eq!(reliable.flush_due(now_unix_ms()).await.len(), 1);

    tokio::time::sleep(Duration::from_millis(210)).await; // backoff-2 (200 ms)
    assert_eq!(reliable.flush_due(now_unix_ms()).await.len(), 1);

    assert_eq!(sender.calls.load(Ordering::SeqCst), 3);
    assert_eq!(reliable.pending_count(), 0);

    let tracker = reliable.tracker_lock().lock().unwrap();
    assert_eq!(tracker.stats(), (0, 0, 1));
    let failed = tracker.due(now_unix_ms()).first().cloned();
    assert!(failed.is_none(), "Failed kayıt due olmaz");
}

#[tokio::test]
async fn per_channel_buckets_isolate() {
    let sender = FlakySender::new("slack", vec![]);
    let reliable = ReliableOutboundSender::new(sender, TokenBucket::new(1, 0.0), POLICY)
        .with_bucket("slack", TokenBucket::new(5, 0.0));

    // slack: 5 token → ilk beşi geçer.
    for index in 0..5 {
        assert!(
            reliable
                .send(OutgoingMessage::new("slack", "C", format!("m{index}")))
                .await
                .is_ok()
        );
    }
    // Altıncı istek sınırlanır (slack bucket'ı boşaldı).
    let error = reliable
        .send(OutgoingMessage::new("slack", "C", "m5"))
        .await
        .unwrap_err();
    assert!(matches!(error, GatewayError::RateLimited { .. }));
}
