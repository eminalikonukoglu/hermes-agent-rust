//! Platform başına rate limit + retry/delivery tracking entegrasyon testleri.
//!
//! Adapter'ların giden ucu [`ReliableOutboundSender`] sarmalısıdır; bu testler
//! sarmalının davranışını somut transport üzerinden doğrular:
//! * token bittiğinde `RateLimited` + tracker'a Pending kayıt,
//! * 429 → sunucu bildirimi backoff'u baskın kılar,
//! * geçici 5xx → `flush_due` retry'ı yeniden dener,
//! * platform varsayılan bucket'ları [`hermes_gateway::default_bucket`].

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use async_trait::async_trait;

use hermes_gateway::{
    DeliveryReceipt, GatewayError, OutboundSender, OutgoingMessage, ReliableOutboundSender,
    RetryPolicy, TokenBucket, default_bucket, now_unix_ms,
};

/// Programlanabilir transport: davranış listesi sırayla tüketilir.
struct ScriptedTransport {
    channel_name: String,
    script: std::sync::Mutex<Vec<Option<u16>>>,
    calls: AtomicUsize,
    body_seen: std::sync::Mutex<Vec<String>>,
}

impl ScriptedTransport {
    fn new(channel: &str, script: Vec<Option<u16>>) -> Arc<Self> {
        Arc::new(Self {
            channel_name: channel.to_owned(),
            script: std::sync::Mutex::new(script),
            calls: AtomicUsize::new(0),
            body_seen: std::sync::Mutex::new(Vec::new()),
        })
    }
}

#[async_trait]
impl OutboundSender for ScriptedTransport {
    fn channel(&self) -> &str {
        &self.channel_name
    }

    async fn send(&self, message: OutgoingMessage) -> Result<DeliveryReceipt, GatewayError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.body_seen.lock().unwrap().push(message.text.clone());
        let next = match self.script.lock() {
            Ok(mut script) if !script.is_empty() => script.remove(0),
            _ => None,
        };
        match next {
            Some(429) => Err(GatewayError::RateLimited { retry_after_ms: 50 }),
            Some(status) => Err(GatewayError::Http {
                status,
                message: "kapalı".into(),
            }),
            None => Ok(DeliveryReceipt {
                message_id: Some("ok".into()),
                sent_at_ms: now_unix_ms(),
            }),
        }
    }
}

#[tokio::test]
async fn exhausted_tokens_return_rate_limited_and_track_pending() {
    // Refill'siz bucket: capacity 1 → ikinci gönderim sınırda.
    let transport = ScriptedTransport::new("telegram", vec![]);
    let reliable = ReliableOutboundSender::new(
        transport.clone(),
        TokenBucket::new(1, 0.0),
        RetryPolicy::default(),
    );

    reliable
        .send(OutgoingMessage::new("telegram", "42", "bir"))
        .await
        .unwrap();
    let error = reliable
        .send(OutgoingMessage::new("telegram", "42", "iki"))
        .await
        .unwrap_err();
    assert!(matches!(error, GatewayError::RateLimited { .. }));
    // İkinci gönderim transport'a ulaşmadı.
    assert_eq!(transport.calls.load(Ordering::SeqCst), 1);
    // Tracker kaydı: bekleyen 1.
    assert_eq!(reliable.pending_count(), 1);
}

#[tokio::test]
async fn server_rate_limit_hint_dominates_retry_schedule() {
    // 429 → Retry-After bildirimi tracker'a işlenir.
    let before = now_unix_ms();
    let transport = ScriptedTransport::new("slack", vec![Some(429)]);
    let reliable = ReliableOutboundSender::new(
        transport.clone(),
        default_bucket("slack"),
        RetryPolicy {
            max_attempts: 2,
            base_backoff_ms: 10,
            max_backoff_ms: 20,
        },
    );

    let error = reliable
        .send(OutgoingMessage::new("slack", "C1", "429'lu"))
        .await
        .unwrap_err();
    let hint = error.retry_after().expect("429 bildirimli");
    assert_eq!(hint, std::time::Duration::from_millis(50));

    let tracker = reliable.tracker_lock().lock().unwrap();
    let record = tracker.records().into_iter().next().expect("kayıt açıldı");
    let next = record.next_retry_ms.expect("retry planlandı");
    // plan = now + backoff(10) ile now + hint(50)'nin büyüğü → hint kazanır.
    // (before + 40: saat-kaymasına toleranslı alt sınır.)
    assert!(next >= before + 40, "hint baskın: {next}");
}

#[tokio::test]
async fn transient_failure_is_retried_via_flush_due() {
    // İlk deneme 503, retry başarılı; flush_due adet: 2 çağrı.
    let transport = ScriptedTransport::new("discord", vec![Some(503)]);
    let reliable = ReliableOutboundSender::new(
        transport.clone(),
        default_bucket("discord"),
        RetryPolicy {
            max_attempts: 3,
            base_backoff_ms: 10,
            max_backoff_ms: 20,
        },
    );

    let error = reliable
        .send(OutgoingMessage::new("discord", "555", "kopuk"))
        .await
        .unwrap_err();
    assert!(error.is_retryable());

    // Vade: base_backoff 10 ms → kısa bekleme yeterli.
    tokio::time::sleep(std::time::Duration::from_millis(30)).await;
    let outcomes = reliable.flush_due(now_unix_ms()).await;
    assert_eq!(outcomes.len(), 1);
    assert!(outcomes[0].outcome.is_ok());
    assert_eq!(transport.calls.load(Ordering::SeqCst), 2);
    assert_eq!(reliable.pending_count(), 0);
}

#[tokio::test]
async fn platform_defaults_have_expected_shapes() {
    // Tablo: her platform kendi bucket'ını alır; bilinmeyen varsayılana düşer.
    for channel in [
        "telegram", "discord", "slack", "matrix", "whatsapp", "webhook", "rest", "ws",
    ] {
        let bucket = default_bucket(channel);
        assert!(bucket.capacity() >= 1.0, "{channel} kapasitesi anlamlı");
        assert!(bucket.per_minute() > 0.0, "{channel} hızı anlamlı");
    }
    assert_eq!(
        default_bucket("bilinmeyen").capacity(),
        default_bucket("webhook").capacity()
    );
}
