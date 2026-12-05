//! Browser tool hata taksonomisi (docs/10-adapters.md §3.4 tarzı sınıflandırma).
//!
//! Hatalar tool gövdelerinde [`ToolOutput::Err`] metnine dönüşür; bağlantı
//! yoksunluğu gibi arızalar retry edilebilir altyapı sınıfıdır, politika
//! reddi değildir (URL/egress reddi [`ToolOutput::Denied`] ile ayrı döner).

use std::fmt;

/// CDP/browser hatası.
#[derive(Debug)]
pub enum BrowserError {
    /// Hedef keşfi HTTP çağrısı arızalandı (port kapalı, yanıt bozuk).
    Discovery(String),
    /// Keşif yanıtında kullanılabilir `type:"page"` hedefi yok.
    NoPageTarget,
    /// WebSocket/CDP bağlantı arızası.
    Connect(String),
    /// JSON-RPC yanıtı hata nesnesi döndürdü.
    Rpc {
        /// CDP `error.message` (+ varsa `error.data`).
        message: String,
    },
    /// Beklenen mesaj zaman aşımı içinde gelmedi.
    Timeout(String),
    /// Mesaj JSON olarak ayrıştırılamadı.
    Protocol(String),
    /// Bağlantı beklenmedik biçimde kapandı.
    Closed,
    /// Geçersiz URL/şema (tool katmanı reddi).
    InvalidUrl(String),
}

impl fmt::Display for BrowserError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Discovery(detail) => write!(f, "hedef keşfi başarısız: {detail}"),
            Self::NoPageTarget => write!(f, "sayfa hedefi bulunamadı (type=page yok)"),
            Self::Connect(detail) => write!(f, "CDP bağlantı hatası: {detail}"),
            Self::Rpc { message } => write!(f, "CDP hatası: {message}"),
            Self::Timeout(detail) => write!(f, "zaman aşımı: {detail}"),
            Self::Protocol(detail) => write!(f, "CDP protokol hatası: {detail}"),
            Self::Closed => write!(f, "CDP bağlantısı kapandı"),
            Self::InvalidUrl(detail) => write!(f, "geçersiz URL: {detail}"),
        }
    }
}

impl std::error::Error for BrowserError {}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    #[test]
    fn display_messages_are_model_friendly() {
        assert_eq!(
            BrowserError::NoPageTarget.to_string(),
            "sayfa hedefi bulunamadı (type=page yok)"
        );
        assert_eq!(
            BrowserError::Rpc {
                message: "x".into()
            }
            .to_string(),
            "CDP hatası: x"
        );
        assert!(BrowserError::Closed.to_string().contains("kapandı"));
    }
}
