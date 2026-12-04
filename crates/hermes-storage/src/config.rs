//! Depolama yapılandırması: DB yolu ve SQLite ayar davranışları.

use std::path::PathBuf;

/// SQLite backend yapılandırması.
///
/// Varsayılanlar base-hermes `persistence/sqlite/_holder.py` kalıtımıdır:
/// WAL açıksa `wal_autocheckpoint=1000` (sayfa), meşgul kilitte 5 sn bekleyiş.
#[derive(Debug, Clone)]
pub struct StorageConfig {
    /// SQLite DB dosya yolu. Özel değer `:memory:` bellek-içi DB açar (testler).
    pub path: PathBuf,
    /// `PRAGMA wal_autocheckpoint` değeri (sayfa cinsinden; 0 = otomatik kapalı).
    pub wal_autocheckpoint: u32,
    /// `busy_timeout` değeri (milisaniye): kilitli DB'de yazma denemesi ne kadar bekler.
    pub busy_timeout_ms: u32,
}

impl StorageConfig {
    /// Verilen dosya yoluna işaret eden, varsayılan ayarlı yapılandırma.
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self {
            path: path.into(),
            wal_autocheckpoint: 1000,
            busy_timeout_ms: 5000,
        }
    }

    /// Bellek-içi DB yapılandırması (`:memory:`); testler ve ephemeral kullanım.
    pub fn in_memory() -> Self {
        Self::new(":memory:")
    }
}

impl Default for StorageConfig {
    fn default() -> Self {
        // Local-first varsayılan: çalışma dizininde tek DB dosyası.
        Self::new("hermes.db")
    }
}
