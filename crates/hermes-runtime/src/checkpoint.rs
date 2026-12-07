//! [`CheckpointStore`] portunun gerçek gerçeklemeleri: session snapshot'ını
//! session kimliği başına bir JSON dosyası ([`FileCheckpointStore`]) veya
//! SQLite `kv` satırı ([`SqliteCheckpointStore`]) olarak saklar.
//!
//! Phase-1 kararı (docs/03 §6.7 notu): tam kopya + dosya tabanlı store;
//! content-addressed dedup (blake3 + zstd) Phase 2'de aynı portun arkasına
//! gelir. I/O ADR 0002 kuralına uygun olarak `tokio::fs` (dosya yolu) veya
//! hermes-storage'ın `spawn_blocking` köprüsü (SQLite) üzerinden yapılır.
//!
//! Seçim [`build_checkpoint_store`] içindedir: `HERMES_DB` env'i doluysa
//! SQLite, yoksa config `checkpoint_dir`'i, ikisi de yoksa checkpoint kapalı.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use async_trait::async_trait;
use hermes_agent::CheckpointStore;
use hermes_state::SessionSnapshot;

use crate::config::RuntimeConfig;

/// Dosya tabanlı snapshot saklayıcı.
///
/// Dosya adı `<sanitize(session_id)>.json`; kimlikteki yol-ayırıcı ve kontrol
/// karakterleri `_`'e çevrilir (path traversal korunması).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileCheckpointStore {
    root: PathBuf,
}

impl FileCheckpointStore {
    /// Verilen dizinde store kurar (dizin henüz yok olabilir).
    #[must_use]
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    /// Store kök dizini.
    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Snapshot'ın yazılacağı dosya yolu.
    fn path_for(&self, session_id: &str) -> PathBuf {
        self.root
            .join(format!("{}.json", sanitize_session_id(session_id)))
    }
}

#[async_trait]
impl CheckpointStore for FileCheckpointStore {
    async fn save(&self, snapshot: &SessionSnapshot) -> anyhow::Result<()> {
        tokio::fs::create_dir_all(&self.root).await?;
        let path = self.path_for(&snapshot.session_id);
        let json = serde_json::to_vec_pretty(snapshot)
            .map_err(|err| anyhow::anyhow!("snapshot serileştirilemedi: {err}"))?;
        tokio::fs::write(&path, json).await?;
        Ok(())
    }

    async fn load(&self, id: &str) -> anyhow::Result<Option<SessionSnapshot>> {
        let path = self.path_for(id);
        if !path.exists() {
            return Ok(None);
        }
        let json = tokio::fs::read(&path).await?;
        let snapshot = serde_json::from_slice(&json)
            .map_err(|err| anyhow::anyhow!("snapshot geri yüklenemedi ({id}): {err}"))?;
        Ok(Some(snapshot))
    }
}

/// Session kimliğini dosya-adı-güvenli hale getirir: harf/rakam/`.`,`-`,`_`
/// dışındaki her karakter `_` olur; sonuç boşsa `session` döner.
fn sanitize_session_id(id: &str) -> String {
    let cleaned: String = id
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || matches!(ch, '.' | '-' | '_') {
                ch
            } else {
                '_'
            }
        })
        .collect();
    if cleaned.is_empty() {
        "session".to_owned()
    } else {
        cleaned
    }
}

/// SQLite tabanlı snapshot saklayıcı: hermes-storage'ın `kv` repo'su
/// üzerinde çalışır.
///
/// Depolama biçimi: `checkpoint:<session_id>` anahtarıyla snapshot JSON'u
/// (upsert). V1 şemasındaki `kv` tablosu kullanılır — ek migration
/// gerektirmez. WAL + `synchronous=NORMAL` crash dayanıklılığı hermes-storage
/// bağlantı kurulumundan gelir; tüm sorgular `spawn_blocking` arkasındadır
/// (docs/06 §8).
#[derive(Debug, Clone)]
pub struct SqliteCheckpointStore {
    kv: hermes_storage::SqliteKv,
}

/// Snapshot'ın KV anahtarı (session başına tek satır, sanitize edilmiş kimlik).
fn checkpoint_key(session_id: &str) -> String {
    format!("checkpoint:{}", sanitize_session_id(session_id))
}

impl SqliteCheckpointStore {
    /// Verilen SQLite DB dosyasında store açar (migration idempotent koşar;
    /// dosya yoksa üst dizinle birlikte oluşturulur).
    ///
    /// # Hatalar
    /// DB açılışı veya şema migration'ı başarısız olursa.
    pub fn new(path: impl Into<PathBuf>) -> anyhow::Result<Self> {
        let storage =
            hermes_storage::Storage::open_sync(hermes_storage::StorageConfig::new(path.into()))
                .map_err(|err| anyhow::anyhow!("checkpoint SQLite DB açılamadı: {err}"))?;
        Ok(Self { kv: storage.kv() })
    }
}

#[async_trait]
impl CheckpointStore for SqliteCheckpointStore {
    async fn save(&self, snapshot: &SessionSnapshot) -> anyhow::Result<()> {
        use hermes_storage::KvRepo as _;
        let json = serde_json::to_string(snapshot)
            .map_err(|err| anyhow::anyhow!("snapshot serileştirilemedi: {err}"))?;
        self.kv
            .set(&checkpoint_key(&snapshot.session_id), &json)
            .await
            .map_err(|err| anyhow::anyhow!("SQLite checkpoint yazılamadı: {err}"))
    }

    async fn load(&self, id: &str) -> anyhow::Result<Option<SessionSnapshot>> {
        use hermes_storage::KvRepo as _;
        let Some(json) = self
            .kv
            .get(&checkpoint_key(id))
            .await
            .map_err(|err| anyhow::anyhow!("SQLite checkpoint okunamadı: {err}"))?
        else {
            return Ok(None);
        };
        let snapshot = serde_json::from_str(&json)
            .map_err(|err| anyhow::anyhow!("snapshot geri yüklenemedi ({id}): {err}"))?;
        Ok(Some(snapshot))
    }
}

/// Checkpoint store seçimi (runtime montaj hattının çağrı noktası).
///
/// * `db_path` (CLI tarafı `HERMES_DB` env'ini besler) doluysa
///   [`SqliteCheckpointStore`] — checkpoint_dir yok sayılır;
/// * yoksa config'in `checkpoint_dir`'iyle [`FileCheckpointStore`];
/// * ikisi de yoksa `Ok(None)` (checkpoint kapalı).
///
/// # Hatalar
/// SQLite DB açılışı başarısız olursa.
pub fn build_checkpoint_store(
    config: &RuntimeConfig,
    db_path: Option<String>,
) -> anyhow::Result<Option<Arc<dyn CheckpointStore>>> {
    if let Some(path) = db_path
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
    {
        return Ok(Some(Arc::new(SqliteCheckpointStore::new(path)?)));
    }
    Ok(config
        .checkpoint_dir
        .as_ref()
        .map(|dir| Arc::new(FileCheckpointStore::new(dir.clone())) as Arc<dyn CheckpointStore>))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use hermes_core::Message;

    fn temp_root(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "hermes-ckpt-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn sample_snapshot(session_id: &str) -> SessionSnapshot {
        let mut snapshot = SessionSnapshot::new(session_id);
        snapshot.append_message(Message::user("merhaba"));
        snapshot.append_message(Message::assistant_text("selam"));
        snapshot.advance_turn();
        snapshot
    }

    #[tokio::test]
    async fn save_and_load_round_trip() {
        let root = temp_root("roundtrip");
        let store = FileCheckpointStore::new(&root);
        let snapshot = sample_snapshot("sess-42");

        store.save(&snapshot).await.unwrap();

        let loaded = store.load("sess-42").await.unwrap().unwrap();
        assert_eq!(loaded, snapshot);
        assert_eq!(loaded.messages.len(), 2);
        assert_eq!(loaded.turn_count, 1);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn missing_snapshot_loads_none() {
        let root = temp_root("missing");
        let store = FileCheckpointStore::new(&root);
        assert!(store.load("hiç-yok").await.unwrap().is_none());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn hostile_session_ids_are_sanitized() {
        let root = temp_root("sanitize");
        let store = FileCheckpointStore::new(&root);
        let snapshot = sample_snapshot("../../etc/passwd");

        store.save(&snapshot).await.unwrap();
        // Dosya kök dışına sızmamalı; düzenlenmiş adla kaydedilmiş olmalı.
        let entries: Vec<String> = std::fs::read_dir(&root)
            .unwrap()
            .filter_map(Result::ok)
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(entries, vec![".._.._etc_passwd.json".to_owned()]);
        assert!(store.load("../../etc/passwd").await.unwrap().is_some());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn sanitize_rules() {
        assert_eq!(sanitize_session_id("cli-01HZX"), "cli-01HZX");
        assert_eq!(sanitize_session_id("a/b\\c:d"), "a_b_c_d");
        assert_eq!(sanitize_session_id(""), "session");
    }
}
