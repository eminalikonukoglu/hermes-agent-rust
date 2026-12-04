//! Manifest doğrulama hataları.

/// [`crate::manifest::PluginManifest`] ayrıştırma/doğrulama hataları.
#[derive(Debug, thiserror::Error)]
pub enum ManifestError {
    /// TOML/JSON söz dizimi veya serde şema ihlali (bilinmeyen alan,
    /// yanlış tip vb.). Mesajlar model-dostudur.
    #[error("manifest ayrıştırılamadı: {0}")]
    Parse(String),
    /// Plugin adı boş veya biçim dışı (1-64, `[A-Za-z0-9_-]`).
    #[error("geçersiz plugin adı: '{0}' (1-64 karakter, [A-Za-z0-9_-])")]
    InvalidName(String),
    /// Sürüm semver `X.Y.Z` değil.
    #[error("geçersiz sürüm: '{value}' (semver X.Y.Z beklenir)")]
    InvalidVersion {
        /// Reddedilen sürüm değeri.
        value: String,
    },
    /// `api_version` desteklenen ana sürümde değil.
    #[error("desteklenmeyen api_version: '{value}' (desteklenen ana sürüm: {supported})")]
    UnsupportedApiVersion {
        /// Bildirilen api_version.
        value: String,
        /// Desteklenen ana sürüm.
        supported: String,
    },
    /// Tool adı biçim dışı.
    #[error("geçersiz tool adı: '{name}' (1-64 karakter, [A-Za-z0-9_-])")]
    InvalidToolName {
        /// Reddedilen tool adı.
        name: String,
    },
    /// Aynı tool adı iki kez bildirildi.
    #[error("tool yineleniyor: '{name}'")]
    DuplicateTool {
        /// Yinelenen tool adı.
        name: String,
    },
    /// Manifest dosyası okuma/yazma hatası.
    #[error("dosya G/Ç hatası: {0}")]
    Io(#[from] std::io::Error),
}
