//! Memory engine hata taksonomisi (docs/06 §6 "zengin hata taksonomisi"
//! ilkesinin v0 karşılığı). Tüm public API'ler [`MemResult`] döner.

use thiserror::Error;

/// [`crate`] operasyonlarının ortak hata tipi.
#[derive(Debug, Error)]
pub enum MemoryError {
    /// Dosya sistemi / DB açılış hataları.
    #[error("io hatası: {0}")]
    Io(#[from] std::io::Error),

    /// rusqlite/SQLite katmanından yükselen hatalar (kısıt ihlalleri dahil).
    #[error("sqlite hatası: {0}")]
    Sqlite(#[from] rusqlite::Error),

    /// Şema migration'ı uygulanamadı veya sürüm uyuşmazlığı (fail-closed).
    #[error("migration hatası: {0}")]
    Migration(String),

    /// İstenen kaynak (kayıt, entity) bulunamadı.
    #[error("kaynak bulunamadı: {0}")]
    NotFound(String),

    /// Provenance alanları yapısal olarak geçersiz/çelişkili — yazma engellendi.
    ///
    /// PLAN §6'nın "en önemli noktası": yanlış-provenance'lı yazım asla
    /// kalıcı hafızaya ulaşamaz (fail-closed).
    #[error("geçersiz provenance: {0}")]
    InvalidProvenance(String),

    /// Geçersiz girdi (boş içerik, boş isim, sınır dışı önem skoru vb.).
    #[error("geçersiz girdi: {0}")]
    InvalidInput(String),

    /// Onay kapısı yazıya izin vermedi: kayıt pending kuyruğa düştü.
    ///
    /// RequireApproval politikasında doğrulanmamış (inference) semantic yazım
    /// bu hata ile reddedilir; kayıt [`crate::gate::PendingApproval`] olarak
    /// bekler.
    #[error("onay gerekiyor: semantic yazım pending kuyruğa alındı ({0})")]
    ApprovalRequired(String),

    /// Tek yazıcı kilidi zehirlendi: kilit tutulurken bir yazıcı panic'ledi.
    #[error("memory db kilidi zehirlendi (yazıcı panic'ledi)")]
    PoisonedLock,

    /// `spawn_blocking` görevi panikledi veya iptal edildi.
    #[error("arka plan görevi tamamlanamadı: {0}")]
    TaskJoin(String),

    /// Depolamadaki kolon verisi beklenen şemayla uyumsuz (bozuk kayıt).
    #[error("kod çözme hatası: {0}")]
    Decode(String),
}

/// [`MemoryError`] kullanan standart sonuç tipi.
pub type MemResult<T> = Result<T, MemoryError>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn error_messages_are_human_readable() {
        let err = MemoryError::InvalidProvenance("test".to_owned());
        assert_eq!(err.to_string(), "geçersiz provenance: test");

        let err = MemoryError::ApprovalRequired("fact-1".to_owned());
        assert!(err.to_string().starts_with("onay gerekiyor"));
    }
}
