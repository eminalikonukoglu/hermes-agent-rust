//! Web tool'larının hata taksonomisi.
//!
//! Bu hatalar tool gövdelerinde [`ToolOutput::Err`] gövdesine dönüşür
//! (model-dostu metin); politika reddi hata DEĞİLDİR — egress kapısı reddi
//! tool katmanında [`ToolOutput::Denied`] olarak ayrı raporlanır
//! (docs/05 §7 onay/ret ayrımıyla uyumlu).

use hermes_core::ToolOutput;

/// Web araçları ortak hatası.
#[derive(Debug, Clone, thiserror::Error)]
pub enum WebToolError {
    /// Taşıma/ağ arızası (DNS, bağlantı, TLS, okuma).
    #[error("ağ hatası: {0}")]
    Transport(String),
    /// HTTP durum kodu 400+ (model-dostu: URL ile birlikte).
    #[error("HTTP {status}: {url}")]
    HttpStatus {
        /// Dönen HTTP durum kodu.
        status: u16,
        /// İstek (yönlendirme sonrası) URL'si.
        url: String,
    },
    /// İçerik türü kabul edilmedi (ör. ikili dosya).
    #[error("kabul edilmeyen içerik türü '{0}': {1}")]
    UnsupportedContentType(String, String),
    /// Hedef ana bilgisayar egress kapısı tarafından reddedildi.
    #[error("egress reddi: {0}")]
    EgressDenied(String),
    /// URL ayrıştırma/şema hatası.
    #[error("geçersiz URL: {0}")]
    InvalidUrl(String),
    /// Arama/crawl ayrıştırma arızası.
    #[error("sayfa ayrıştırma hatası: {0}")]
    Parse(String),
}

/// [`WebToolError`] → [`ToolOutput`] eşlemesi: egress reddi `Denied`,
/// diğerleri `Err` (ikisi de model-dostu metin taşır).
pub(crate) fn to_output(err: &WebToolError) -> ToolOutput {
    match err {
        WebToolError::EgressDenied(_) => ToolOutput::Denied(err.to_string()),
        _ => ToolOutput::Err(err.to_string()),
    }
}
