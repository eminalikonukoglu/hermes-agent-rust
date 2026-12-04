//! Provider hata taksonomisi (docs/04-provider-engine.md §4.3'ün compatible
//! transport'un kullandığı alt kümesi).
//!
//! Sınıflandırma HTTP durum satırı + yanıt gövdesi kokusuna dayanır; router
//! katmanı `retryable()` ile zamansal-iyileşme (retry) ve kalıcı (failover/
//! abort) kararını ayırır. Gövde metinleri hata mesajına yalnızca provider'ın
//! kendi hata alanından (`error.message`) alınır; ham gövde asla olduğu gibi
//! taşınmaz — secret redaction (§8) ve "log gövde içeriği yazmaz" kuralı için.

use std::time::Duration;

use thiserror::Error;

/// Transport/normalize katmanının üretebileceği tüm hatalar.
#[derive(Debug, Clone, Error)]
pub enum ProviderError {
    /// Kimlik doğrulama/kot erişim hatası (401/403; 402 faturalama da buraya
    /// düşer — taksonominin bu fazındaki en yakın sınıf).
    #[error("kimlik doğrulama hatası: {message}")]
    Auth {
        /// İnsan-okur açıklama.
        message: String,
    },
    /// Hız sınırı (429). `retry_after` sunucunun söylediği bekleme süresi.
    #[error("hız sınırı: {message}")]
    RateLimited {
        /// İnsan-okur açıklama.
        message: String,
        /// `Retry-After` başlığından çözülen süre (saniye tamsayısı).
        retry_after: Option<Duration>,
    },
    /// İsteğin reddi (400/404/422 vb.) — alan onarımı olmadan tekrar anlamsız.
    #[error("geçersiz istek: {message}")]
    InvalidRequest {
        /// İnsan-okur açıklama.
        message: String,
    },
    /// Bağlam penceresi aşıldı — retry değildir; context engine'e (compress) iade edilir.
    #[error("bağlam penceresi aşıldı: {message}")]
    ContextOverflow {
        /// İnsan-okur açıklama.
        message: String,
    },
    /// Sunucu tarafı geçici hata (5xx, bozuk gateway, JSON-olmayan akış gövdesi).
    #[error("sunucu hatası: {message}")]
    Server {
        /// İnsan-okur açıklama.
        message: String,
        /// Biliniyorsa HTTP durum kodu (SSE içi hatalarda `None`).
        status: Option<u16>,
    },
    /// Ağ/timeout hatası — bağlantı kurulamadı, okuma koptu.
    #[error("ağ hatası: {message}")]
    Network {
        /// İnsan-okur açıklama.
        message: String,
    },
}

/// Gövdede bağlam taşması kokusu — küçük harfe çevrilip aranan ipuçları.
/// Provider'lar arasında en yaygın kalıplar; yanlış-pozitif bedeli yalnızca
/// gereksiz bir compress turudur, yanlış-negatif bedeli sonsuz retry'dır:
/// bu yüzden liste tutkulu genişletilir.
const CONTEXT_OVERFLOW_HINTS: [&str; 5] = [
    "context_length_exceeded",
    "maximum context length",
    "context window",
    "too many tokens",
    "reduce the length",
];

/// Hata mesajında kullanılan uzunluk üst sınırı (ham gövde asla bütün olarak taşınmaz).
const MAX_EMBEDDED_BODY_LEN: usize = 240;

impl ProviderError {
    /// Zamansal iyileşme beklentisiyle aynı rota üzerinde retry anlamlı mı?
    ///
    /// `RateLimited`/`Server`/`Network` evet; `Auth`, `InvalidRequest` ve
    /// `ContextOverflow` hayır (docs/04 §4.3 karar tablosunun transport-uç görünümü).
    #[must_use]
    pub fn retryable(&self) -> bool {
        matches!(
            self,
            Self::RateLimited { .. } | Self::Server { .. } | Self::Network { .. }
        )
    }

    /// Hatanın insan-okur mesajı (Display öneki olmadan).
    #[must_use]
    pub fn message(&self) -> &str {
        match self {
            Self::Auth { message }
            | Self::RateLimited { message, .. }
            | Self::InvalidRequest { message }
            | Self::ContextOverflow { message }
            | Self::Server { message, .. }
            | Self::Network { message } => message,
        }
    }

    /// HTTP durum kodu + yanıt gövdesi + `Retry-After` değerinden hata üretir.
    ///
    /// Sınıflandırma tablosu (docs/04 §4.3 status→reason tablosunun alt kümesi):
    /// 401/403→`Auth`, 402→`Auth`(faturalama), 429→`RateLimited`,
    /// 400/404/422→gövde kokusuna göre `ContextOverflow`|`InvalidRequest`,
    /// 408 ve 5xx→`Server`, diğerleri→`Server`.
    #[must_use]
    pub fn from_status(status: u16, body: &str, retry_after: Option<Duration>) -> Self {
        let message = extract_error_message(body);
        match status {
            401..=403 => Self::Auth { message },
            429 => Self::RateLimited {
                message,
                retry_after,
            },
            400 | 404 | 422 => {
                if is_context_overflow(&message) {
                    Self::ContextOverflow { message }
                } else {
                    Self::InvalidRequest { message }
                }
            }
            _ => Self::Server {
                message,
                status: Some(status),
            },
        }
    }

    /// `reqwest::Error`'ı taksonomiye çevirir: gövde çözümleme bozukluğu
    /// `Server`, geri kalan (timeout/connect/istek) `Network` sayılır.
    #[must_use]
    pub fn from_reqwest(err: &reqwest::Error) -> Self {
        if err.is_decode() {
            Self::Server {
                message: "yanıt gövdesi çözümlenemedi".to_string(),
                status: None,
            }
        } else {
            Self::Network {
                message: err.to_string(),
            }
        }
    }
}

impl From<reqwest::Error> for ProviderError {
    fn from(err: reqwest::Error) -> Self {
        Self::from_reqwest(&err)
    }
}

/// Gövdeden provider'ın hata mesajını çıkarır: OpenAI `{"error":{"message":…}}`,
/// `{"message":…}`, `{"detail":…}` biçimleri tanınır; hiçbiri yoksa gövdenin
/// başı (kırpılmış) kullanılır. Ham gövde büyüklüğü `MAX_EMBEDDED_BODY_LEN`
/// ile sınırlıdır.
#[must_use]
pub fn extract_error_message(body: &str) -> String {
    let from_json = serde_json::from_str::<serde_json::Value>(body)
        .ok()
        .and_then(|value| {
            let error = &value["error"];
            error["message"]
                .as_str()
                .or_else(|| error.as_str())
                .or_else(|| value["message"].as_str())
                .or_else(|| value["detail"].as_str())
                .map(str::to_string)
        });
    let raw = from_json.unwrap_or_else(|| body.trim().to_string());
    truncate_message(&raw)
}

fn truncate_message(message: &str) -> String {
    if message.chars().count() <= MAX_EMBEDDED_BODY_LEN {
        message.to_string()
    } else {
        let cut = message
            .char_indices()
            .nth(MAX_EMBEDDED_BODY_LEN)
            .map_or(message.len(), |(index, _)| index);
        let mut cut_message = message[..cut].to_string();
        cut_message.push('…');
        cut_message
    }
}

fn is_context_overflow(message: &str) -> bool {
    let lowered = message.to_lowercase();
    CONTEXT_OVERFLOW_HINTS
        .iter()
        .any(|hint| lowered.contains(hint))
}

/// `Retry-After` başlık değerini süreye çevirir. Yalnızca saniye tamsayısı
/// biçimi tanınır; HTTP-tarih biçimi (nadiren kullanılır) `None` döner —
/// üst katman kendi varsayılan backoff'unu uygular.
#[must_use]
pub fn parse_retry_after(value: Option<&reqwest::header::HeaderValue>) -> Option<Duration> {
    let raw = value?.to_str().ok()?;
    raw.trim().parse::<u64>().ok().map(Duration::from_secs)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    #[test]
    fn maps_status_classes_to_taxonomy() {
        let auth = ProviderError::from_status(401, r#"{"error":{"message":"bad key"}}"#, None);
        assert!(matches!(auth, ProviderError::Auth { .. }));
        assert!(!auth.retryable());

        let overflow = ProviderError::from_status(
            400,
            r#"{"error":{"message":"This model's maximum context length is 8192 tokens"}}"#,
            None,
        );
        assert!(matches!(overflow, ProviderError::ContextOverflow { .. }));
        assert!(!overflow.retryable());

        let invalid = ProviderError::from_status(400, r#"{"error":{"message":"bad field"}}"#, None);
        assert!(matches!(invalid, ProviderError::InvalidRequest { .. }));

        let server = ProviderError::from_status(503, "overloaded", None);
        assert!(matches!(
            server,
            ProviderError::Server {
                status: Some(503),
                ..
            }
        ));
        assert!(server.retryable());

        let network = ProviderError::Network {
            message: "dns".to_string(),
        };
        assert!(network.retryable());
    }

    #[test]
    fn rate_limited_keeps_retry_after() {
        let err = ProviderError::from_status(429, "slow down", Some(Duration::from_secs(7)));
        match err {
            ProviderError::RateLimited { retry_after, .. } => {
                assert_eq!(retry_after, Some(Duration::from_secs(7)));
            }
            other => panic!("beklenmeyen sınıf: {other:?}"),
        }
    }

    #[test]
    fn parses_retry_after_header() {
        let value = reqwest::header::HeaderValue::from_static("7");
        assert_eq!(
            parse_retry_after(Some(&value)),
            Some(Duration::from_secs(7))
        );

        let date = reqwest::header::HeaderValue::from_static("Wed, 04 Dec 2026 00:00:00 GMT");
        assert_eq!(parse_retry_after(Some(&date)), None);
        assert_eq!(parse_retry_after(None), None);
    }

    #[test]
    fn extracts_nested_error_message_and_truncates() {
        assert_eq!(
            extract_error_message(r#"{"error":{"message":"kısa hata"}}"#),
            "kısa hata"
        );
        let long = "x".repeat(500);
        let extracted = extract_error_message(&long);
        assert!(extracted.chars().count() <= MAX_EMBEDDED_BODY_LEN + 1);
        assert!(extracted.ends_with('…'));
    }
}
