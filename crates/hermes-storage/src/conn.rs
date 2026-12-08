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

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use std::sync::Arc;

    use serde_json::json;

    use super::*;
    use crate::error::StorageResult;
    use crate::repo_sessions::{MessageInput, SessionRepo as _};

    /// Disk dolu enjeksiyonu: `PRAGMA max_page_count` ile gerçek SQLite
    /// SQLITE_FULL hatası üretilir; rollback garantileri doğrulanır.
    #[tokio::test]
    async fn disk_full_rolls_back_and_recovers() {
        let dir = tempfile::tempdir().unwrap();
        let config = StorageConfig::new(dir.path().join("diskfull.db"));
        let mut conn = open_connection(&config).unwrap();
        crate::migrations::run(&mut conn).unwrap();

        let handle = Arc::new(StorageHandle {
            conn: Mutex::new(conn),
        });
        let sessions = crate::repo_sessions::SqliteSessions {
            handle: Arc::clone(&handle),
        };

        sessions.create_session("s-full", &json!({})).await.unwrap();
        let updated_before: i64 = {
            let guard = handle.conn.lock().unwrap();
            guard
                .query_row(
                    "SELECT updated_at FROM sessions WHERE id = 's-full'",
                    [],
                    |row| row.get(0),
                )
                .unwrap()
        };

        // Disk dolu simülasyonu: dosya bugünkü sayfa sayısında kilitlenir;
        // büyüme gerektiren her yazım SQLITE_FULL döner.
        let page_count: i64 = {
            let guard = handle.conn.lock().unwrap();
            guard
                .query_row("PRAGMA page_count", [], |row| row.get(0))
                .unwrap()
        };
        {
            let guard = handle.conn.lock().unwrap();
            guard
                .execute_batch(&format!("PRAGMA max_page_count = {page_count};"))
                .unwrap();
        }

        // 64 KiB içerik: taşma sayfaları → yeni sayfa gerekir → dolu.
        let big = "x".repeat(64 * 1024);
        let err = sessions
            .append_message(
                "s-full",
                &MessageInput::new("user", json!([{"type": "text", "text": big}])),
            )
            .await
            .unwrap_err();
        match &err {
            StorageError::Sqlite(inner) => assert!(
                inner.to_string().to_lowercase().contains("full"),
                "SQLITE_FULL bekleniyordu: {inner}"
            ),
            other => panic!("Sqlite hatası bekleniyordu: {other:?}"),
        }

        // Rollback değişmezleri: satır yok, updated_at değişmemiş.
        let (count, updated_after): (i64, i64) = {
            let guard = handle.conn.lock().unwrap();
            (
                guard
                    .query_row(
                        "SELECT COUNT(*) FROM messages WHERE session_id = 's-full'",
                        [],
                        |row| row.get(0),
                    )
                    .unwrap(),
                guard
                    .query_row(
                        "SELECT updated_at FROM sessions WHERE id = 's-full'",
                        [],
                        |row| row.get(0),
                    )
                    .unwrap(),
            )
        };
        assert_eq!(count, 0, "kısmi satır kalmamalı");
        assert_eq!(updated_before, updated_after, "updated_at dokunulmamalı");

        // Toparlanma: limit kalkar, küçük yazım seq=1 ile başarılı olur
        // (arızalı deneme seq tüketmedi).
        {
            let guard = handle.conn.lock().unwrap();
            guard
                .execute_batch("PRAGMA max_page_count = 2147483647;")
                .unwrap();
        }
        let seq = sessions
            .append_message(
                "s-full",
                &MessageInput::new("user", json!([{"type": "text", "text": "küçük"}])),
            )
            .await
            .unwrap();
        assert_eq!(seq, 1);
    }

    /// Zehirlenmiş kilit: kilit altında panic → TaskJoin + sonrasında
    /// PoisonedLock (fail-closed; sessiz düzeltme yok).
    #[tokio::test]
    async fn poisoned_lock_fails_closed() {
        let dir = tempfile::tempdir().unwrap();
        let storage = Storage::open_sync(StorageConfig::new(dir.path().join("poison.db"))).unwrap();
        storage
            .sessions()
            .create_session("s-poison", &json!({}))
            .await
            .unwrap();

        // Kilit altında panikleyen op (doğrudan handle ile).
        let err: StorageError = storage
            .handle
            .with(|_conn: &mut rusqlite::Connection| -> StorageResult<()> {
                panic!("bilinçli panik (poison testi)");
            })
            .await
            .unwrap_err();
        assert!(
            matches!(err, StorageError::TaskJoin(_)),
            "join hatası bekleniyordu: {err:?}"
        );

        // Fail-closed: sonraki her op PoisonedLock ile ret edilir; store
        // kendini sessizce "düzeltmez" (persist-before-execute invariant'ı).
        for _ in 0..2 {
            let err = storage
                .sessions()
                .append_message(
                    "s-poison",
                    &MessageInput::new("user", json!([{"type": "text", "text": "x"}])),
                )
                .await
                .unwrap_err();
            assert!(
                matches!(err, StorageError::PoisonedLock),
                "PoisonedLock bekleniyordu: {err:?}"
            );
        }
    }
}
