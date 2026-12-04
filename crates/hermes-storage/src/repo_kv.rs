//! Basit anahtar-değer repo'su: checkpoint/metadata kalıcılığı.
//!
//! Value düz metindir (serde_json::to_string sonucu JSON dizeyi de dahil);
//! yapıyı tüketici belirler (docs/06'daki "backend-nötr" ilkesinin en
//! yalın hali). Phase 2'de checkpoint/shadow-state bunun üstüne kurulur.

use async_trait::async_trait;
use rusqlite::params;

use crate::error::StorageResult;

/// Anahtar-değer kalıcılık port'u. Uygulama: [`SqliteKv`].
#[async_trait]
pub trait KvRepo: Send + Sync {
    /// Anahtarın son değerini döner; yoksa `Ok(None)`.
    async fn get(&self, key: &str) -> StorageResult<Option<String>>;

    /// Değeri yazar/günceller (upsert).
    async fn set(&self, key: &str, value: &str) -> StorageResult<()>;

    /// Anahtarı siler; gerçekten silindiyse `Ok(true)`.
    async fn delete(&self, key: &str) -> StorageResult<bool>;

    /// Verilen önek ile başlayan anahtarları alfabetik sırayla döner.
    async fn keys(&self, prefix: &str) -> StorageResult<Vec<String>>;
}

/// [`KvRepo`] trait'inin SQLite uygulaması; [`crate::conn::Storage`]
/// üzerinden elde edilir (`storage.kv()`).
#[derive(Debug, Clone)]
pub struct SqliteKv {
    pub(crate) handle: std::sync::Arc<crate::conn::StorageHandle>,
}

#[async_trait]
impl KvRepo for SqliteKv {
    async fn get(&self, key: &str) -> StorageResult<Option<String>> {
        let key = key.to_owned();
        self.handle
            .with(move |conn| {
                let value = conn.query_row("SELECT v FROM kv WHERE k = ?1", params![key], |row| {
                    row.get::<_, String>(0)
                });
                match value {
                    Ok(value) => Ok(Some(value)),
                    Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
                    Err(err) => Err(err.into()),
                }
            })
            .await
    }

    async fn set(&self, key: &str, value: &str) -> StorageResult<()> {
        let key = key.to_owned();
        let value = value.to_owned();
        self.handle
            .with(move |conn| {
                conn.execute(
                    "INSERT INTO kv (k, v) VALUES (?1, ?2)
                     ON CONFLICT (k) DO UPDATE SET v = excluded.v",
                    params![key, value],
                )?;
                Ok(())
            })
            .await
    }

    async fn delete(&self, key: &str) -> StorageResult<bool> {
        let key = key.to_owned();
        self.handle
            .with(move |conn| {
                let changed = conn.execute("DELETE FROM kv WHERE k = ?1", params![key])?;
                Ok(changed > 0)
            })
            .await
    }

    async fn keys(&self, prefix: &str) -> StorageResult<Vec<String>> {
        // LIKE yerine substr karşılaştırma: `%`/`_` kaçış derdi yok.
        let prefix = prefix.to_owned();
        self.handle
            .with(move |conn| {
                let mut stmt = conn.prepare(
                    "SELECT k FROM kv
                     WHERE substr(k, 1, length(?1)) = ?1
                     ORDER BY k ASC",
                )?;
                let rows = stmt.query_map(params![prefix], |row| row.get::<_, String>(0))?;
                let mut keys = Vec::new();
                for row in rows {
                    keys.push(row?);
                }
                Ok(keys)
            })
            .await
    }
}
