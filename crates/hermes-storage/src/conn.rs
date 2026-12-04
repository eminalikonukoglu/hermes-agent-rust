//! SQLite bağlantı çekirdeği: WAL modu, PRAGMA ayarları ve "tek yazıcı"
//! modeli (base-hermes `persistence/sqlite/_holder.py` kalıtımı).
//!
//! * Tek [`rusqlite::Connection`] `std::sync::Mutex` ardında tutulur; tüm
//!   sorgular `tokio::task::spawn_blocking` içinde koşar — async çalışma
//!   zamanının iş parçacıkları bloklanmaz, yazmalar mutex'te sıraya girer.
//! * PRAGMA'lar: `journal_mode=WAL` (crash-güvenli append-only transcript
//!   için), `synchronous=NORMAL` (WAL ile güvenli hız/dayanıklılık dengesi),
//!   `foreign_keys=ON` (session olmadan message yazılamaz) ve `busy_timeout`.
//! * Periyodik PASSIVE WAL checkpoint ve sınırlı read-only okuma havuzu
//!   Phase 2 işidir (docs/06 §8.2); burada tek bağlantı hem okur hem yazar.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::caps::PersistenceCapabilities;
use crate::config::StorageConfig;
use crate::error::{StorageError, StorageResult};
use crate::migrations;

/// Paylaşılan bağlantı çekirdeği; [`Storage`] ve repo'lar `Arc` ile paylaşır.
#[derive(Debug)]
pub struct StorageHandle {
    conn: Mutex<rusqlite::Connection>,
}

impl StorageHandle {
    /// Kilit altında senkron bir SQLite işlemi koşturur (`spawn_blocking` ile).
    ///
    /// Bu, tüm SQLite erişiminin geçtiği tek kapıdır: async tarafındaki
    /// çağrılar mutex'te sıraya girer; blocking havuzundaki iş parçacığı
    /// ancak o işlem boyunca bloklanır.
    pub(crate) async fn with<T, F>(self: &Arc<Self>, op: F) -> StorageResult<T>
    where
        F: FnOnce(&mut rusqlite::Connection) -> StorageResult<T> + Send + 'static,
        T: Send + 'static,
    {
        let conn = Arc::clone(self);
        tokio::task::spawn_blocking(move || {
            let mut guard = match conn.conn.lock() {
                Ok(guard) => guard,
                Err(_) => return Err(StorageError::PoisonedLock),
            };
            op(&mut guard)
        })
        .await
        .map_err(|join| StorageError::TaskJoin(join.to_string()))?
    }
}

/// SQLite-backed storage: migration'lı, WAL modunda, tek yazıcılı handle.
///
/// Klonlanabilir; tüm klonlar aynı bağlantıyı paylaşır (tek yazıcı garantisi
/// nesne düzeyinde değil, bağlantı düzeyindedir).
#[derive(Debug, Clone)]
pub struct Storage {
    handle: Arc<StorageHandle>,
    config: StorageConfig,
}

impl Storage {
    /// DB'yi açar, PRAGMA'ları uygular ve şema migration'larını koşturur
    /// (async; dosya IO'su `spawn_blocking` arkasındadır).
    pub async fn open(config: StorageConfig) -> StorageResult<Self> {
        tokio::task::spawn_blocking(move || Self::open_sync(config))
            .await
            .map_err(|join| StorageError::TaskJoin(join.to_string()))?
    }

    /// [`Storage::open`] eşzamanlı karşılığı (senkron bağlamlar için).
    pub fn open_sync(config: StorageConfig) -> StorageResult<Self> {
        let mut conn = open_connection(&config)?;
        migrations::run(&mut conn)?;

        tracing::info!(
            path = %config.path.display(),
            version = migrations::SCHEMA_VERSION,
            "SQLite storage açıldı"
        );

        Ok(Self {
            handle: Arc::new(StorageHandle {
                conn: Mutex::new(conn),
            }),
            config,
        })
    }

    /// Açılışta kullanılan yapılandırma.
    pub fn config(&self) -> &StorageConfig {
        &self.config
    }

    /// Bu backend'in ilan ettiği yetenekler (docs/06 §8.1 deseni).
    pub fn capabilities(&self) -> PersistenceCapabilities {
        PersistenceCapabilities::SQLITE
    }

    /// Session/message repo'su.
    pub fn sessions(&self) -> crate::repo_sessions::SqliteSessions {
        crate::repo_sessions::SqliteSessions {
            handle: Arc::clone(&self.handle),
        }
    }

    /// Anahtar-değer repo'su (checkpoint/metadata).
    pub fn kv(&self) -> crate::repo_kv::SqliteKv {
        crate::repo_kv::SqliteKv {
            handle: Arc::clone(&self.handle),
        }
    }
}

/// Bağlantıyı açar ve migration-hariç PRAGMA'ları uygular.
fn open_connection(config: &StorageConfig) -> StorageResult<rusqlite::Connection> {
    if config.path.as_os_str() != ":memory:"
        // Parent dizin yoksa oluştur (`:memory:` için atla).
        && let Some(parent) = config.path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)?;
    }

    let conn = rusqlite::Connection::open(&config.path)?;

    // `journal_mode` bir değer DÖNDÜRÜR (wal/memory/...); sorgu ile uygulayıp
    // sonucu loglarız. `:memory:` DB'de WAL uygulanamaz ve SQLite "memory"
    // döndürür — hata değil, bilinen davranış.
    let journal: String = conn.query_row("PRAGMA journal_mode = WAL", [], |row| row.get(0))?;
    tracing::debug!(journal = %journal, "journal_mode");

    conn.execute_batch(
        "PRAGMA synchronous = NORMAL;
         PRAGMA foreign_keys = ON;",
    )?;
    conn.execute_batch(&format!(
        "PRAGMA wal_autocheckpoint = {};",
        config.wal_autocheckpoint
    ))?;
    conn.busy_timeout(Duration::from_millis(u64::from(config.busy_timeout_ms)))?;

    Ok(conn)
}
