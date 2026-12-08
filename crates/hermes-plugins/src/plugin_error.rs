//! Plugin runtime hataları.

use crate::manifest_error::ManifestError;
use crate::remote::RemoteError;

/// [`crate::plugin::Plugin`] ve plugin host hataları.
///
/// Trait sınırı hata-agnostiktir (yukarı katman [`ToolOutput::Err`]
/// gövdesine çevirir); bu enum crate içi yüzeyin tip dilidir.
#[derive(Debug, thiserror::Error)]
pub enum PluginError {
    /// Manifest doğrulama/parse arızası.
    #[error("manifest hatası: {0}")]
    Manifest(#[from] ManifestError),
    /// Uzak transport/protokol arızası.
    #[error("uzak bağlantı hatası: {0}")]
    Remote(#[from] RemoteError),
    /// WASM plugin host arızası (yükleme/limit/trap — ayrıntı
    /// [`crate::wasm::WasmError`] varyantlarındadır).
    #[error("wasm plugin hatası: {0}")]
    Wasm(#[from] crate::wasm::WasmError),
    /// Çağrılan tool manifest'te bildirilmedi.
    #[error("tool bulunamadı: '{name}'")]
    UnknownTool {
        /// Bilinmeyen tool adı.
        name: String,
    },
    /// Henüz uygulanmamış yetenek (ör. WASM host).
    #[error("desteklenmeyen yetenek: {0}")]
    Unsupported(String),
    /// Dosya/dizin G/Ç hatası.
    #[error("G/Ç hatası: {0}")]
    Io(#[from] std::io::Error),
}
