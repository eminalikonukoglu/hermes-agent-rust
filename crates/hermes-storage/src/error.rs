//! Depolama hata taksonomisi — docs/06 §8 "zengin hata taksonomisi" ilkelerinin
//! SQLite backend'i için minimal karşılığı. Tüm repo metodları [`StorageResult`]
//! döner; tüketici katmanlar (örn. `hermes-state`) bu tipi kendi hata tiplerine
//! `?` ile çevirir.

use thiserror::Error;

/// `hermes-storage` operasyonlarının ortak hata tipi.
///
/// Varyant seti PLAN'da istenen temel kümdür (Io, Sqlite, Migration, NotFound,
/// PoisonedLock); Serde ve TaskJoin, JSON kolon dönüşümü ile tokio
/// `spawn_blocking` köprüsünün gerektirdiği ek varyantlardır.
#[derive(Debug, Error)]
pub enum StorageError {
    /// DB dosyası oluşturma/asma gibi dosya sistemi hataları.
    #[error("io hatası: {0}")]
    Io(#[from] std::io::Error),

    /// rusqlite/SQLite katmanından yükselen hatalar (kısıt ihlalleri dahil).
    #[error("sqlite hatası: {0}")]
    Sqlite(#[from] rusqlite::Error),

    /// Şema migration'ı uygulanamadı veya sürüm/checksum uyuşmazlığı (fail-closed).
    #[error("migration hatası: {0}")]
    Migration(String),

    /// İstenen kaynak (session, kayıt) bulunamadı.
    #[error("kaynak bulunamadı: {0}")]
    NotFound(String),

    /// Tek yazıcı kilidi zehirlendi: kilit tutulurken bir yazıcı panic'ledi.
    ///
    /// Persist-before-execute invariant'ı gereği bu durum çağıran tarafa açıkça
    /// bildirilir; sessizce yutulmaz (docs/03 §7.1 `PersistenceBroken` kökü).
    #[error("storage kilidi zehirlendi (yazıcı panic'ledi)")]
    PoisonedLock,

    /// `spawn_blocking` görevi panikledi veya iptal edildi (runtime kapanıyor).
    #[error("arka plan görevi tamamlanamadı: {0}")]
    TaskJoin(String),

    /// JSON kolon serileştirme/serileştirmeyi çözme hatası.
    #[error("serde hatası: {0}")]
    Serde(#[from] serde_json::Error),
}

/// [`StorageError`] kullanan standart sonuç tipi.
pub type StorageResult<T> = Result<T, StorageError>;

impl StorageError {
    /// Hata zincirini `anyhow::Error`'a çevirir — üst katmanlar (runtime,
    /// CLI) hata raporlamasında `anyhow` kullanır; docs/06 hata taksonomisi
    /// alt tipiyle `?` üzerinden sorunsuz birleşir.
    pub fn into_anyhow(self) -> anyhow::Error {
        self.into()
    }
}
