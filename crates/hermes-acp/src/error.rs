//! Crate-içi hata kelimesi: [`AcpError`].
//!
//! ACP handler'ları doğrudan [`AcpError`] döndürür (trait sınırında anyhow
//! kullanılmaz); `thiserror` türetilmiş `std::error::Error` uygulaması
//! sayesinde hata gerektiren herhangi bir üst katmana taşınabilir.

use serde_json::Value;

/// ACP sunucu/istemci hataları.
#[derive(Debug, thiserror::Error)]
pub enum AcpError {
    /// Bağlantı kapandı (transport EOF ya da istemci kapanışı).
    #[error("bağlantı kapandı")]
    Closed,
    /// Altta yatan G/Ç hatası.
    #[error("G/Ç hatası: {0}")]
    Io(#[from] std::io::Error),
    /// Serileştirme/çözümleme hatası.
    #[error("JSON hatası: {0}")]
    Json(#[from] serde_json::Error),
    /// Protokol ihlali (beklenmedik yanıt biçimi, sürüm uyuşmazlığı…).
    #[error("protokol hatası: {0}")]
    Protocol(String),
    /// İsteğe hata yanıtı geldi (standart ya da sunucu tanımlı kod).
    #[error("ACP karşı tarafı hata döndürdü ({code}): {message}")]
    RequestFailed {
        /// JSON-RPC hata kodu.
        code: i64,
        /// Hata mesajı.
        message: String,
        /// Yapılandırılmış ek bilgi.
        data: Option<Value>,
    },
    /// Handler'ın bildirdiği iş hatası; servis döngüsü bunu
    /// `INTERNAL_ERROR` koduyla istemciye yansıtır.
    #[error("işleyici hatası: {0}")]
    Handler(String),
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    #[test]
    fn handler_error_message_is_readable() {
        let err = AcpError::Handler("oturum bulunamadı".into());
        assert!(err.to_string().contains("oturum bulunamadı"));

        let err = AcpError::RequestFailed {
            code: crate::rpc::METHOD_NOT_FOUND,
            message: "yok".into(),
            data: None,
        };
        assert!(err.to_string().contains("-32601"));
    }
}
