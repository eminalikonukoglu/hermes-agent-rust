//! Memory SQLite çekirdeği: WAL, tek yazıcı, migration —
//! `hermes-storage::conn` deseninin crate-içi karşılığı.
//!
//! Neden ayrı DB? `hermes-storage` şeması session transcript'ine aittir ve
//! memory tablolarını (episodes/entities/facts/relations + FTS5) taşımaz;
//! bu crate'e dokunmak yasaktır. Memory kendi DB dosyasını (veya `:memory:`)
//! açar, aynı pratikleri uygular: WAL + `synchronous=NORMAL`, tek
//! `rusqlite::Connection` mutex arkasında, tüm sorgular `spawn_blocking`.
//!
//! FTS5: `bundled` SQLite'a `fts5` özelliğiyle derlenir (bkz. Cargo.toml
//! gerekçesi); sanal tablo `memory_fts`, episode/fact gövdelerini tek
//! keyword kanalında toplar.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use crate::error::{MemResult, MemoryError};

/// Paylaşılan bağlantı çekirdeği; tüm repo'lar `Arc` ile paylaşır.
#[derive(Debug)]
pub struct MemoryDbHandle {
    conn: Mutex<rusqlite::Connection>,
}

impl MemoryDbHandle {
    /// Kilit altında senkron bir SQLite işlemi koşturur (`spawn_blocking` ile).
    ///
    /// Tüm SQLite erişiminin tek kapısı: async tarafı bloklanmaz, yazmalar
    /// mutex'te serileşir (tek yazıcı modeli).
    pub(crate) async fn with<T, F>(self: &Arc<Self>, op: F) -> MemResult<T>
    where
        F: FnOnce(&mut rusqlite::Connection) -> MemResult<T> + Send + 'static,
        T: Send + 'static,
    {
        let conn = Arc::clone(self);
        tokio::task::spawn_blocking(move || {
            let mut guard = match conn.conn.lock() {
                Ok(guard) => guard,
                Err(_) => return Err(MemoryError::PoisonedLock),
            };
            op(&mut guard)
        })
        .await
        .map_err(|join| MemoryError::TaskJoin(join.to_string()))?
    }
}

/// Memory engine SQLite çekirdeği; `episodes()` ve `semantic()` repo'larına
/// ev sahipliği eder. Klonlanabilir; klonlar aynı bağlantıyı paylaşır.
#[derive(Debug, Clone)]
pub struct MemoryDb {
    handle: Arc<MemoryDbHandle>,
    path: PathBuf,
}

/// Güncel memory şema sürümü (`PRAGMA user_version`).
pub const SCHEMA_VERSION: i64 = 1;

/// V1 — memory taban şeması.
///
/// * `episodes`: L2 episodic kayıtları (source/tier/status kolon-projeksiyonu).
/// * `entities`/`facts`/`relations`: L3 semantic tabloları; entity adı
///   `UNIQUE(kind, norm_name)` ile dedupe'lenir.
/// * `memory_fts`: FTS5 sanal tablo — episode/fact gövdelerinin keyword
///   kanalı. Standalone (external-content değil): silmeler `DELETE FROM`
///   ile açıkça yönetilir.
pub const V1_SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS episodes (
    id TEXT PRIMARY KEY,
    session_id TEXT,
    turn INTEGER,
    source_kind TEXT NOT NULL,
    source_detail TEXT NOT NULL DEFAULT '',
    tier INTEGER NOT NULL,
    score REAL NOT NULL,
    status TEXT NOT NULL,
    content TEXT NOT NULL,
    importance REAL NOT NULL,
    access_count INTEGER NOT NULL DEFAULT 0,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    last_accessed_at INTEGER NOT NULL,
    expires_at INTEGER
);

CREATE INDEX IF NOT EXISTS idx_episodes_session
    ON episodes (session_id, created_at);

CREATE INDEX IF NOT EXISTS idx_episodes_created_at
    ON episodes (created_at);

CREATE TABLE IF NOT EXISTS entities (
    id TEXT PRIMARY KEY,
    kind TEXT NOT NULL,
    name TEXT NOT NULL,
    norm_name TEXT NOT NULL,
    importance REAL NOT NULL,
    source_kind TEXT NOT NULL,
    source_detail TEXT NOT NULL DEFAULT '',
    tier INTEGER NOT NULL,
    score REAL NOT NULL,
    session_id TEXT,
    turn INTEGER,
    access_count INTEGER NOT NULL DEFAULT 0,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    last_accessed_at INTEGER NOT NULL,
    UNIQUE (kind, norm_name)
);

CREATE TABLE IF NOT EXISTS facts (
    id TEXT PRIMARY KEY,
    entity_id TEXT NOT NULL REFERENCES entities (id) ON DELETE CASCADE,
    source_kind TEXT NOT NULL,
    source_detail TEXT NOT NULL DEFAULT '',
    tier INTEGER NOT NULL,
    score REAL NOT NULL,
    session_id TEXT,
    turn INTEGER,
    status TEXT NOT NULL,
    content TEXT NOT NULL,
    importance REAL NOT NULL,
    access_count INTEGER NOT NULL DEFAULT 0,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    last_accessed_at INTEGER NOT NULL,
    expires_at INTEGER
);

CREATE INDEX IF NOT EXISTS idx_facts_entity
    ON facts (entity_id, created_at);

CREATE TABLE IF NOT EXISTS relations (
    id TEXT PRIMARY KEY,
    subject_id TEXT NOT NULL REFERENCES entities (id) ON DELETE CASCADE,
    predicate TEXT NOT NULL,
    object_id TEXT NOT NULL REFERENCES entities (id) ON DELETE CASCADE,
    source_kind TEXT NOT NULL,
    source_detail TEXT NOT NULL DEFAULT '',
    tier INTEGER NOT NULL,
    score REAL NOT NULL,
    session_id TEXT,
    turn INTEGER,
    status TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    valid_until INTEGER
);

CREATE INDEX IF NOT EXISTS idx_relations_subject
    ON relations (subject_id);

CREATE INDEX IF NOT EXISTS idx_relations_object
    ON relations (object_id);

CREATE VIRTUAL TABLE IF NOT EXISTS memory_fts USING fts5(
    ref_kind UNINDEXED,
    ref_id UNINDEXED,
    body
);
";

/// Tüm migration toplulukları; `MIGRATIONS[i]` şemayı `i+1` sürümüne taşır.
const MIGRATIONS: &[&str] = &[V1_SCHEMA];

impl MemoryDb {
    /// DB'yi açar (async), PRAGMA'ları uygular ve migration'ları koşturur.
    ///
    /// # Errors
    /// Dosya açılışı/PRAGMA/migration hataları [`MemoryError`] olarak döner.
    pub async fn open(path: impl Into<PathBuf>) -> MemResult<Self> {
        let path = path.into();
        tokio::task::spawn_blocking(move || Self::open_sync(path))
            .await
            .map_err(|join| MemoryError::TaskJoin(join.to_string()))?
    }

    /// [`MemoryDb::open`] eşzamanlı karşılığı (testler ve senkron bağlam).
    ///
    /// # Errors
    /// Dosya açılışı/PRAGMA/migration hataları [`MemoryError`] olarak döner.
    pub fn open_sync(path: impl Into<PathBuf>) -> MemResult<Self> {
        let path = path.into();
        let mut conn = open_connection(&path)?;
        run_migrations(&mut conn)?;

        tracing::info!(path = %path.display(), version = SCHEMA_VERSION, "memory db açıldı");

        Ok(Self {
            handle: Arc::new(MemoryDbHandle {
                conn: Mutex::new(conn),
            }),
            path,
        })
    }

    /// Bellek-içi DB (`:memory:`); testler ve ephemeral kullanım.
    ///
    /// # Errors
    /// `:memory:` açılışı pratikte hata vermez; yine de [`MemoryError`] döner.
    pub fn open_in_memory() -> MemResult<Self> {
        Self::open_sync(":memory:")
    }

    /// Açılışta kullanılan DB yolu.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// L2 episode repo'su.
    #[must_use]
    pub fn episodes(&self) -> crate::episodes::SqliteEpisodes {
        crate::episodes::SqliteEpisodes {
            handle: Arc::clone(&self.handle),
        }
    }

    /// L3 semantic repo'su.
    #[must_use]
    pub fn semantic(&self) -> crate::semantic::SqliteSemantic {
        crate::semantic::SqliteSemantic {
            handle: Arc::clone(&self.handle),
        }
    }
}

/// FTS5 satırını transaction içinde upsert eder (eski satır silinir, yenisi
/// yazılır). `tx`/`conn` repo tarafında zaten transaction bağlamındadır.
pub(crate) fn fts_upsert_tx(
    tx: &rusqlite::Transaction<'_>,
    ref_kind: &str,
    ref_id: &crate::ids::MemoryId,
    body: &str,
) -> MemResult<()> {
    tx.execute(
        "DELETE FROM memory_fts WHERE ref_id = ?1",
        rusqlite::params![ref_id.to_string()],
    )?;
    tx.execute(
        "INSERT INTO memory_fts (ref_kind, ref_id, body) VALUES (?1, ?2, ?3)",
        rusqlite::params![ref_kind, ref_id.to_string(), body],
    )?;
    Ok(())
}

/// FTS5 satırını transaction içinde kaldırır (retire edilen kayıt
/// keyword kanalında çıkmasın).
pub(crate) fn fts_remove_tx(
    conn: &rusqlite::Connection,
    ref_id: &crate::ids::MemoryId,
) -> MemResult<()> {
    conn.execute(
        "DELETE FROM memory_fts WHERE ref_id = ?1",
        rusqlite::params![ref_id.to_string()],
    )?;
    Ok(())
}

/// FTS5 sorgu metnini güvenli MATCH ifadesine çevirir: boşlukla ayrılan
/// token'lar tırnak içine alınır (FTS5 sözdizimi enjeksiyonu önlenir).
/// Hiç token kalmazsa `None` döner — çağıran boş sonuç dönmelidir.
#[must_use]
pub fn fts_query(input: &str) -> Option<String> {
    let tokens: Vec<String> = input
        .split_whitespace()
        .map(|token| token.replace('"', ""))
        .filter(|token| !token.is_empty())
        .map(|token| format!("\"{token}\""))
        .collect();
    if tokens.is_empty() {
        None
    } else {
        Some(tokens.join(" "))
    }
}

/// Bağlantıyı açar ve migration-hariç PRAGMA'ları uygular.
fn open_connection(path: &Path) -> MemResult<rusqlite::Connection> {
    if path.as_os_str() != ":memory:"
        && let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)?;
    }

    let conn = rusqlite::Connection::open(path)?;

    // WAL crash dayanıklılığı sağlar; `:memory:` DB'de SQLite "memory"
    // döndürür — bilinen davranış, hata değil.
    let journal: String = conn.query_row("PRAGMA journal_mode = WAL", [], |row| row.get(0))?;
    tracing::debug!(journal = %journal, "memory db journal_mode");

    conn.execute_batch(
        "PRAGMA synchronous = NORMAL;
         PRAGMA foreign_keys = ON;
         PRAGMA busy_timeout = 5000;",
    )?;

    Ok(conn)
}

/// PRAGMA `user_version` tabanlı migration (idempotent, fail-closed):
/// sayaç hedefin üzerindeyse "ileri sürüm DB" hatası — sessiz düzeltme yok.
fn run_migrations(conn: &mut rusqlite::Connection) -> MemResult<()> {
    let current: i64 = conn.query_row("PRAGMA user_version", [], |row| row.get(0))?;
    if current > SCHEMA_VERSION {
        return Err(MemoryError::Migration(format!(
            "memory db user_version beklenenden ileri: {current} > {SCHEMA_VERSION}"
        )));
    }

    for (idx, sql) in MIGRATIONS.iter().enumerate() {
        let target = (idx as i64) + 1;
        if current >= target {
            continue;
        }

        tracing::info!(
            from = current,
            to = target,
            "memory şema migration uygulanıyor"
        );
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        tx.execute_batch(sql)?;
        tx.commit()?;

        // PRAGMA parametre bağlamaz; değer bizim ürettiğimiz integer'dır.
        conn.execute_batch(&format!("PRAGMA user_version = {target};"))?;
    }

    let final_version: i64 = conn.query_row("PRAGMA user_version", [], |row| row.get(0))?;
    if final_version != SCHEMA_VERSION {
        return Err(MemoryError::Migration(format!(
            "memory db user_version beklenen {SCHEMA_VERSION} değil: {final_version}"
        )));
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    #[tokio::test]
    async fn opens_in_memory_and_migration_sets_version() {
        let db = MemoryDb::open_in_memory().unwrap();
        let version: i64 = db
            .episodes()
            .handle
            .with(|conn| Ok(conn.query_row("PRAGMA user_version", [], |row| row.get(0))?))
            .await
            .unwrap();
        assert_eq!(version, SCHEMA_VERSION);
    }

    #[tokio::test]
    async fn fts_query_is_escaped_and_tokenized() {
        assert_eq!(
            fts_query("kırmızı araba").as_deref(),
            Some("\"kırmızı\" \"araba\"")
        );
        // Tırnak enjeksiyonu temizlenir.
        assert_eq!(fts_query("a\"b c").as_deref(), Some("\"ab\" \"c\""));
        assert_eq!(fts_query("   "), None);
        assert_eq!(fts_query(""), None);
    }

    #[tokio::test]
    async fn migration_rejects_newer_schema() {
        // İleri sürüm DB fail-closed: Migration hatası (sessiz düzeltme yok).
        let dir = std::env::temp_dir().join(format!(
            "hermes-memory-test-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("forward.db");
        {
            let conn = rusqlite::Connection::open(&path).unwrap();
            conn.execute_batch("PRAGMA user_version = 99;").unwrap();
        }
        let err = MemoryDb::open_sync(&path).unwrap_err();
        assert!(matches!(err, MemoryError::Migration(_)));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
