//! Skill sisteminin hata türü.

use std::io;

/// `hermes-skills` işlemlerinin tek hata türü.
///
/// Dört varyant sözleşmesi sabittir (docs/08-skills-learning.md §3.3, §4.2):
/// ayrıştırma, HARDLINE doğrulama, bulunamadı ve IO.
#[derive(Debug, thiserror::Error)]
pub enum SkillError {
    /// SKILL.md frontmatter'ı ayrıştırılamadı: YAML bozuk, `---` sınırlayıcısı
    /// eksik ya da zorunlu bir alan (`name`/`description`/`version`) yok.
    #[error("ayrıştırma hatası: {detail}")]
    Parse {
        /// Hatanın insan-okur gerekçesi.
        detail: String,
    },
    /// Manifest HARDLINE doğrulaması geçemedi: isim kuralı
    /// (`^[a-z0-9][a-z0-9-]*$`), `description` ≤ 60 karakter vb.
    #[error("doğrulama hatası: {detail}")]
    Validation {
        /// İhlal edilen kuralın açıklaması.
        detail: String,
    },
    /// İstenen skill, sürüm kaydı veya içerik blob'u depoda yok.
    #[error("bulunamadı: {detail}")]
    NotFound {
        /// Neyin bulunamadığı.
        detail: String,
    },
    /// Dosya sistemi hatası (okuma/yazma/dizin işlemleri).
    #[error("io hatası: {source}")]
    Io {
        /// Altta yatan IO hatası.
        #[from]
        source: io::Error,
    },
}
