//! Learning loop hata tipi: tek [`LearnError`] bütün aşamaları kapsar.

use hermes_skills::SkillError;

/// Learning loop hataları.
#[derive(Debug, thiserror::Error)]
pub enum LearnError {
    /// Değerlendirme yeniden kullanılabilir desen üretmedi; taslak yazılmaz.
    #[error("taslak üretilemedi: {0}")]
    NotReusable(String),
    /// Deterministik doğrulama (şema/istek) ihlali.
    #[error("doğrulama hatası: {0}")]
    Validation(String),
    /// `hermes-skills` registry/sürüm deposu hatasının sarmalanması.
    #[error("skill registry hatası: {0}")]
    Registry(#[from] SkillError),
}
