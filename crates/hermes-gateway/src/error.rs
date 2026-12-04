//! Gateway hata taksonomisi.
//!
//! Crate yüzeyinin tek hata tipi [`GatewayError`]'dır; crate-içi hata tipi
//! kuralına uyar (ADR 0005 ek karar 3 — anyhow yalnızca core trait sınırları
//! içindir). `Http`/`RateLimited`/`Network` gönderici katmanından yükselir;
//! `Config` kurulum, `Storage` kalıcılık ve `Serde` payload hatalarını taşır.

use std::time::Duration;

/// Gateway yüzeyinin tek hata tipi.
#[derive(Debug, thiserror::Error)]
pub enum GatewayError {
    /// Yapılandırma hatası (eksik token, geçersiz URL, boş alan…).
    #[error("gateway yapılandırma hatası: {0}")]
    Config(String),

    /// Kayıtlı olmayan kanal adı.
    #[error("kanal bulunamadı: {0}")]
    ChannelNotFound(String),

    /// Uzak taraf 2xx dışı HTTP yanıtı döndürdü.
    #[error("HTTP {status}: {message}")]
    Http {
        /// HTTP durum kodu.
        status: u16,
        /// Kısaltılmış yanıt gövdesi / hata açıklaması.
        message: String,
    },

    /// Sunucu 429 döndürdü; `retry_after_ms` sunucu bildirimiyse o, değilse
    /// politika varsayılanıdır.
    #[error("hız sınırı, {retry_after_ms} ms sonra yeniden dene")]
    RateLimited {
        /// Yeniden deneme için beklenmesi önerilen süre (ms).
        retry_after_ms: u64,
    },

    /// Ağ/transport hatası (bağlantı, DNS, timeout, gövde okuma…).
    #[error("ağ hatası: {0}")]
    Network(String),

    /// Gövde serileştirme/çözümleme hatası.
    #[error("serileştirme hatası: {0}")]
    Serde(#[from] serde_json::Error),

    /// Router/session kalıcılığı hatası.
    #[error("gateway depolama hatası: {0}")]
    Storage(String),

    /// İptal edilen operasyon (ADR 0002 iptal sözleşmesi).
    #[error("iptal edildi")]
    Cancelled,

    /// Sınıflandırılamayan diğer hatalar.
    #[error("{0}")]
    Other(String),
}

impl GatewayError {
    /// Hata geçici mi (aynı istek yeniden denenebilir mi)?
    ///
    /// Politika hataları (config/kanal/serde) asla retry edilmez; 5xx ve
    /// 408 geçicidir; 429 [`GatewayError::RateLimited`] olarak ayrışır ve
    /// retry edilebilir ama [`GatewayError::retry_after`] ile planlanır.
    #[must_use]
    pub fn is_retryable(&self) -> bool {
        match self {
            Self::Http { status, .. } => *status >= 500 || *status == 408,
            Self::RateLimited { .. } | Self::Network(_) => true,
            Self::Config(_)
            | Self::ChannelNotFound(_)
            | Self::Serde(_)
            | Self::Storage(_)
            | Self::Cancelled
            | Self::Other(_) => false,
        }
    }

    /// [`GatewayError::RateLimited`] ise önerilen bekleme süresi.
    #[must_use]
    pub fn retry_after(&self) -> Option<Duration> {
        match self {
            Self::RateLimited { retry_after_ms } => Some(Duration::from_millis(*retry_after_ms)),
            _ => None,
        }
    }
}
