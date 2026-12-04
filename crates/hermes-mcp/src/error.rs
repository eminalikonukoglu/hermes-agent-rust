//! Crate-içi hata kelimesi: [`McpError`].
//!
//! ADR-0005 kuralına uygun: crate içi hatalar `thiserror` enum'idur ve
//! `std::error::Error` uyguladığından `anyhow::Error`'a `?` ile yayınlanır;
//! trait sınırı (`hermes_core::Tool::call`) anyhow taşır.

use serde_json::Value;

/// MCP istemcisinin ve köprü katmanının hataları.
#[derive(Debug, thiserror::Error)]
pub enum McpError {
    /// Bağlantı kapandı (transport EOF ya da istemci kapanışı); yeni istek
    /// gönderilemez.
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
    #[error("MCP sunucusu hata döndürdü ({code}): {message}")]
    RequestFailed {
        /// JSON-RPC hata kodu.
        code: i64,
        /// Hata mesajı.
        message: String,
        /// Yapılandırılmış ek bilgi.
        data: Option<Value>,
    },
    /// Araç çağrısı zaman aşımına uğradı.
    #[error("MCP çağrısı zaman aşımına uğradı")]
    Timeout,
    /// `hermes-core` sözleşme hatası (ör. geçersiz şema).
    #[error("çekirdek sözleşme hatası: {0}")]
    Core(#[from] hermes_core::CoreError),
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    #[test]
    fn errors_convert_into_anyhow() {
        let err: anyhow::Error = McpError::Closed.into();
        assert!(err.to_string().contains("bağlantı kapandı"));

        let err: anyhow::Error = McpError::RequestFailed {
            code: crate::rpc::METHOD_NOT_FOUND,
            message: "yok".into(),
            data: None,
        }
        .into();
        assert!(err.to_string().contains("-32601"));

        let core = hermes_core::CoreError::SchemaError("şema bozuk".into());
        let err: anyhow::Error = McpError::from(core).into();
        assert!(err.to_string().contains("şema bozuk"));
    }
}
