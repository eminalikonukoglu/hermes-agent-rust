//! Outbound göndericiler: platform HTTP API'leri.
//!
//! Ortak sözleşme [`OutboundSender`]; somut sürücüler:
//! * [`telegram::TelegramSender`] — Bot API `sendMessage`,
//! * [`discord::DiscordWebhookSender`] — webhook uç noktası,
//! * [`slack::SlackWebhookSender`] — incoming webhook,
//! * [`webhook::GenericWebhookSender`] — genel JSON POST + opsiyonel
//!   [`crate::sender::hmac`] imzası.
//!
//! Hepsinin testleri wiremock ile **offline** koşar; gerçek ağ erişimi yoktur.
//! API anahtarları yalnızca env/config'den alınır (çağıranın sorumluluğu);
//! crate içinde kodlanmış secret yoktur.

pub mod discord;
pub mod hmac;
pub mod slack;
pub mod telegram;
pub mod webhook;

use std::time::Duration;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};

use crate::error::GatewayError;
use crate::message::OutgoingMessage;

/// Bir gönderimin makbuzu.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DeliveryReceipt {
    /// Platformun döndürdüğü mesaj kimliği (platform sağlamıyorsa `None`).
    pub message_id: Option<String>,
    /// Gönderim zamanı (UNIX ms).
    pub sent_at_ms: u64,
}

/// Gönderici sözleşmesi: tek bir giden mesajı platforma iletir.
///
/// [`crate::adapter::ChannelAdapter`] yüzeyi bunu sarmalar; retry/hız sınırı
/// [`crate::reliable::ReliableOutboundSender`] işidir (sorumluluk ayrımı:
/// transport yalnızca wire + HTTP, docs/04 §3 deseni).
#[async_trait]
pub trait OutboundSender: Send + Sync {
    /// Göndericinin kanal adı (`"telegram"`, …).
    fn channel(&self) -> &str;

    /// Mesajı platforma gönderir.
    ///
    /// # Hatalar
    /// * [`GatewayError::Http`] — 2xx dışı yanıt,
    /// * [`GatewayError::RateLimited`] — 429 (+ `Retry-After`),
    /// * [`GatewayError::Network`] — transport hatası,
    /// * [`GatewayError::Serde`] — beklenen yanıt şeması bozuk.
    async fn send(&self, message: OutgoingMessage) -> Result<DeliveryReceipt, GatewayError>;
}

/// Varsayılan HTTP istemcisi: rustls tabanlı, sınırlı timeout'lu.
///
/// `unwrap_or_default` güvenlidir: `reqwest::Client::builder().build()` yalnız
/// client oluşturma hatasında (pool kurulumu) başarısız olur; `Default`
/// uygulaması aynı yolla standart client üretir, panic yok.
#[must_use]
pub fn default_http_client() -> reqwest::Client {
    reqwest::Client::builder()
        .user_agent(concat!("hermes-gateway/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(30))
        .build()
        .unwrap_or_default()
}

/// 2xx dışı yanıtları [`GatewayError`]'a sınıflandırır.
///
/// 429'da `Retry-After` başlığı (saniye) okunur; başlık yok/bozuk ise 1 sn
/// politika varsayılanı kullanılır. Gövde ilk 300 karakterle kısaltılır
/// (log/anahtar sızıntısı yüzeyini küçük tutmak için).
pub(crate) fn error_from_response(
    status: u16,
    retry_after_secs: Option<&str>,
    body: String,
) -> GatewayError {
    if status == 429 {
        let retry_after_ms = retry_after_secs
            .and_then(|value| value.trim().parse::<u64>().ok())
            .unwrap_or(1)
            .saturating_mul(1_000);
        GatewayError::RateLimited { retry_after_ms }
    } else {
        let snippet: String = body.chars().take(300).collect();
        GatewayError::Http {
            status,
            message: snippet,
        }
    }
}

/// Yanıttan `Retry-After` (saniye) başlığını düz metin olarak okur.
pub(crate) fn retry_after_header(response: &reqwest::Response) -> Option<String> {
    response
        .headers()
        .get(reqwest::header::RETRY_AFTER)
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    #[test]
    fn classifies_429_with_retry_after() {
        let error = error_from_response(429, Some("12"), "slow down".into());
        assert!(error.is_retryable());
        assert_eq!(error.retry_after(), Some(Duration::from_millis(12_000)));
    }

    #[test]
    fn classifies_429_without_header_to_default() {
        let error = error_from_response(429, None, String::new());
        assert_eq!(error.retry_after(), Some(Duration::from_secs(1)));
    }

    #[test]
    fn classifies_server_error_as_retryable_http() {
        let error = error_from_response(503, None, "upstream".into());
        assert!(error.is_retryable());
        assert_eq!(error.retry_after(), None);
        let error = error_from_response(400, None, "bad".into());
        assert!(!error.is_retryable());
    }
}
