//! L2 — Episodic Memory port'u ve SQLite uygulaması.
//!
//! docs/06 §4.1 L2 profili: SQLite (WAL) + FTS5 keyword kanalı + zaman
//! indeksi; **silme yok, arşivleme var** (`Retired`/`Archived` durumları).
//! Şema [`crate::db::V1_SCHEMA`]'da; her append episode + FTS satırını tek
//! transaction'da yazar (store-index atomikliği, docs/06 §8.1
//! `transactional=true` yeteneğinin karşılığı).

use async_trait::async_trait;
use rusqlite::params;

use crate::db::{fts_query, fts_remove_tx, fts_upsert_tx};
use crate::error::{MemResult, MemoryError};
use crate::ids::MemoryId;
use crate::provenance::{
    Confidence, ConfidenceTier, MemorySource, NewProvenance, Provenance, default_importance,
    initial_status, validate_write_provenance,
};
use crate::record::{Episode, Lifecycle, MemoryStatus};
use crate::time::unix_millis;

/// FTS5 kayıt türü etiketi: episode gövdeleri bu etiketle indekslenir.
pub(crate) const FTS_KIND_EPISODE: &str = "episode";

/// Yeni episode yazım taslağı. Provenance zorunludur; doğrulama
/// ([`validate_provenance`]) yazım sırasında çalışır.
#[derive(Debug, Clone, PartialEq)]
pub struct NewEpisode {
    /// Provenance + önem + damga taslağı.
    pub meta: NewProvenance,
    /// Episode metni (boş olamaz).
    pub content: String,
    /// Politik süre sonu (epoch ms); `None` = dolmaz.
    pub expires_at: Option<i64>,
}

impl NewEpisode {
    /// Metin + provenance taslağı.
    #[must_use]
    pub fn new(meta: NewProvenance, content: impl Into<String>) -> Self {
        Self {
            meta,
            content: content.into(),
            expires_at: None,
        }
    }
}

/// Keyword kanalının tek sonucu: kayıt referansı + ham bm25 sırası.
#[derive(Debug, Clone, PartialEq)]
pub struct KeywordHit {
    /// Eşleşen kaydın kimliği.
    pub record_id: MemoryId,
    /// SQLite `bm25()` ham skoru (negatif; daha negatif = daha iyi).
    pub bm25: f64,
    /// FTS gövdesinin kopyası (fusion fixture/testlerde içeriği görmek için).
    pub body: String,
}

/// L2 episodic store port'u (docs/06 `MemoryStore`'un L2 bölümü).
///
/// Uygulama: [`SqliteEpisodes`]. Testler sahte impl ile bu trait'i
/// kullanabilir (dyn-compatible'dır).
#[async_trait]
pub trait EpisodeStore: Send + Sync {
    /// Episode yazar (episode + FTS satırı tek transaction'da).
    ///
    /// Provenance doğrulaması burada çalışır: geçersiz provenance yazımı
    /// [`MemoryError::InvalidProvenance`] ile engellenir; boş içerik
    /// [`MemoryError::InvalidInput`] ile.
    ///
    /// # Errors
    /// [`MemoryError::InvalidProvenance`], [`MemoryError::InvalidInput`],
    /// [`MemoryError::Sqlite`].
    async fn append(&self, draft: &NewEpisode) -> MemResult<Episode>;

    /// Kimlikle episode; yoksa `Ok(None)`.
    ///
    /// # Errors
    /// [`MemoryError::Sqlite`], kod çözme hataları [`MemoryError::Decode`].
    async fn get(&self, id: &MemoryId) -> MemResult<Option<Episode>>;

    /// En yeni `limit` episode (created_at desc, tie-break id).
    ///
    /// # Errors
    /// [`MemoryError::Sqlite`], [`MemoryError::Decode`].
    async fn recent(&self, limit: usize) -> MemResult<Vec<Episode>>;

    /// FTS5 keyword araması; en iyi `limit` eşleşme (bm25 asc).
    ///
    /// Boş/token'sız sorgu boş sonuç döner (sorgu sentaks hatası asla
    /// tüketiciye sızmaz).
    ///
    /// # Errors
    /// [`MemoryError::Sqlite`], [`MemoryError::Decode`].
    async fn keyword_search(&self, query: &str, limit: usize) -> MemResult<Vec<KeywordHit>>;

    /// Retrieval erişim damgası: `access_count += 1`, `last_accessed_at = now`.
    /// Kayıt yoksa sessizce no-op (erişim yarışında kayıp kabul edilebilir).
    ///
    /// # Errors
    /// [`MemoryError::Sqlite`].
    async fn touch(&self, id: &MemoryId, now: i64) -> MemResult<()>;

    /// Durum güncelleme (arşiv/retire). `Retired` geçişinde FTS satırı
    /// kaldırılır — emekli kayıt keyword kanalında bir daha çıkmaz.
    ///
    /// Kayıt yoksa [`MemoryError::NotFound`].
    ///
    /// # Errors
    /// [`MemoryError::NotFound`], [`MemoryError::Sqlite`].
    async fn set_status(&self, id: &MemoryId, status: MemoryStatus, now: i64) -> MemResult<()>;

    /// Durum filtresiyle episode listesi (decay pass ve testler için).
    ///
    /// # Errors
    /// [`MemoryError::Sqlite`], [`MemoryError::Decode`].
    async fn list_by_status(&self, status: MemoryStatus, limit: usize) -> MemResult<Vec<Episode>>;

    /// Toplam episode sayısı.
    ///
    /// # Errors
    /// [`MemoryError::Sqlite`].
    async fn count(&self) -> MemResult<u64>;
}

/// [`EpisodeStore`] trait'inin SQLite uygulaması; [`crate::db::MemoryDb`]
/// üzerinden elde edilir (`db.episodes()`).
#[derive(Debug, Clone)]
pub struct SqliteEpisodes {
    pub(crate) handle: std::sync::Arc<crate::db::MemoryDbHandle>,
}

impl Episode {
    /// Yeni episode kurar; `created_at`/`updated_at`/`last_accessed_at`
    /// aynı damgayı alır. (Repo içi kullanım + test fabrikaları.)
    #[must_use]
    pub fn new(
        id: MemoryId,
        provenance: Provenance,
        content: impl Into<String>,
        importance: f64,
        now: i64,
    ) -> Self {
        let status = initial_status(provenance.confidence.tier);
        Self {
            id,
            provenance,
            status,
            content: content.into(),
            importance,
            lifecycle: Lifecycle {
                created_at: now,
                updated_at: now,
                last_accessed_at: now,
                access_count: 0,
                expires_at: None,
            },
        }
    }

    /// Kayıt doğrulanmış-benzeri mi (`Observed`/`Verified`)?
    ///
    /// `false` dönen kayıtlar retrieval çıktısında "unverified" etiketi taşır.
    #[must_use]
    pub fn is_verified_like(&self) -> bool {
        self.provenance.confidence.tier.is_verified_like()
    }
}

#[async_trait]
impl EpisodeStore for SqliteEpisodes {
    async fn append(&self, draft: &NewEpisode) -> MemResult<Episode> {
        // İlk yazım: yapısal + kaynak-tier çelişki kuralları.
        validate_write_provenance(&draft.meta.provenance)?;
        if draft.content.trim().is_empty() {
            return Err(MemoryError::InvalidInput(
                "episode içeriği boş olamaz".to_owned(),
            ));
        }

        let tier = draft.meta.provenance.confidence.tier;
        let importance = draft
            .meta
            .importance
            .unwrap_or_else(|| default_importance(tier));
        let importance = importance.clamp(0.0, 1.0);
        let episode = Episode::new(
            MemoryId::new(),
            draft.meta.provenance.clone(),
            draft.content.clone(),
            importance,
            draft.meta.created_at.unwrap_or_else(unix_millis),
        );
        let expires_at = draft.expires_at;

        let content = draft.content.clone();
        self.handle
            .with(move |conn| {
                let tx =
                    conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
                tx.execute(
                    "INSERT INTO episodes
                        (id, session_id, turn, source_kind, source_detail, tier, score,
                         status, content, importance, access_count, created_at, updated_at,
                         last_accessed_at, expires_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, 0, ?11, ?11, ?11, ?12)",
                    params![
                        episode.id.to_string(),
                        episode.provenance.session_id,
                        episode.provenance.turn,
                        episode.provenance.source.kind(),
                        episode.provenance.source.detail(),
                        episode.provenance.confidence.tier.as_i64(),
                        episode.provenance.confidence.score,
                        episode.status.as_str(),
                        content,
                        importance,
                        episode.lifecycle.created_at,
                        expires_at,
                    ],
                )?;
                fts_upsert_tx(&tx, FTS_KIND_EPISODE, &episode.id, &content)?;
                tx.commit()?;
                tracing::debug!(episode = %episode.id, "episode persist edildi");
                Ok(episode)
            })
            .await
    }

    async fn get(&self, id: &MemoryId) -> MemResult<Option<Episode>> {
        let id = id.to_string();
        self.handle
            .with(move |conn| {
                let episode = conn
                    .query_row(
                        "SELECT id, session_id, turn, source_kind, source_detail, tier, score,
                                status, content, importance, access_count, created_at,
                                updated_at, last_accessed_at, expires_at
                         FROM episodes WHERE id = ?1",
                        params![id],
                        row_to_episode,
                    )
                    .map(Some)
                    .or_else(|err| match err {
                        rusqlite::Error::QueryReturnedNoRows => Ok(None),
                        other => Err(other),
                    })?;
                Ok(episode)
            })
            .await
    }

    async fn recent(&self, limit: usize) -> MemResult<Vec<Episode>> {
        self.handle
            .with(move |conn| {
                let mut stmt = conn.prepare(
                    "SELECT id, session_id, turn, source_kind, source_detail, tier, score,
                            status, content, importance, access_count, created_at,
                            updated_at, last_accessed_at, expires_at
                     FROM episodes
                     ORDER BY created_at DESC, id ASC
                     LIMIT ?1",
                )?;
                let rows = stmt.query_map(
                    params![i64::try_from(limit).unwrap_or(i64::MAX)],
                    row_to_episode,
                )?;
                collect_rows(rows)
            })
            .await
    }

    async fn keyword_search(&self, query: &str, limit: usize) -> MemResult<Vec<KeywordHit>> {
        let Some(match_expr) = fts_query(query) else {
            return Ok(Vec::new());
        };
        self.handle
            .with(move |conn| {
                let mut stmt = conn.prepare(
                    "SELECT ref_id, bm25(memory_fts), body
                     FROM memory_fts
                     WHERE memory_fts MATCH ?1
                     ORDER BY bm25(memory_fts) ASC, ref_id ASC
                     LIMIT ?2",
                )?;
                let rows = stmt.query_map(
                    params![match_expr, i64::try_from(limit).unwrap_or(i64::MAX)],
                    |row| {
                        let id_text: String = row.get(0)?;
                        let bm25: f64 = row.get(1)?;
                        let body: String = row.get(2)?;
                        Ok((
                            MemoryId::from(uuid::Uuid::parse_str(&id_text).map_err(|err| {
                                rusqlite::Error::FromSqlConversionFailure(
                                    0,
                                    rusqlite::types::Type::Text,
                                    Box::new(err),
                                )
                            })?),
                            bm25,
                            body,
                        ))
                    },
                )?;
                let mut hits = Vec::new();
                for row in rows {
                    let (record_id, bm25, body) = row?;
                    hits.push(KeywordHit {
                        record_id,
                        bm25,
                        body,
                    });
                }
                Ok(hits)
            })
            .await
    }

    async fn touch(&self, id: &MemoryId, now: i64) -> MemResult<()> {
        let id = id.to_string();
        self.handle
            .with(move |conn| {
                conn.execute(
                    "UPDATE episodes
                     SET access_count = access_count + 1, last_accessed_at = ?2
                     WHERE id = ?1",
                    params![id, now],
                )?;
                Ok(())
            })
            .await
    }

    async fn set_status(&self, id: &MemoryId, status: MemoryStatus, now: i64) -> MemResult<()> {
        let memory_id = *id;
        let id = id.to_string();
        let status_text = status.as_str().to_owned();
        self.handle
            .with(move |conn| {
                let tx =
                    conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
                let changed = tx.execute(
                    "UPDATE episodes SET status = ?2, updated_at = ?3 WHERE id = ?1",
                    params![id, status_text, now],
                )?;
                if changed == 0 {
                    return Err(MemoryError::NotFound(format!("episode: {id}")));
                }
                if status == MemoryStatus::Retired {
                    fts_remove_tx(&tx, &memory_id)?;
                }
                tx.commit()?;
                Ok(())
            })
            .await
    }

    async fn list_by_status(&self, status: MemoryStatus, limit: usize) -> MemResult<Vec<Episode>> {
        let status_text = status.as_str().to_owned();
        self.handle
            .with(move |conn| {
                let mut stmt = conn.prepare(
                    "SELECT id, session_id, turn, source_kind, source_detail, tier, score,
                            status, content, importance, access_count, created_at,
                            updated_at, last_accessed_at, expires_at
                     FROM episodes
                     WHERE status = ?1
                     ORDER BY created_at ASC, id ASC
                     LIMIT ?2",
                )?;
                let rows = stmt.query_map(
                    params![status_text, i64::try_from(limit).unwrap_or(i64::MAX)],
                    row_to_episode,
                )?;
                collect_rows(rows)
            })
            .await
    }

    async fn count(&self) -> MemResult<u64> {
        self.handle
            .with(move |conn| {
                let count: i64 =
                    conn.query_row("SELECT COUNT(*) FROM episodes", [], |row| row.get(0))?;
                Ok(u64::try_from(count).unwrap_or(u64::MAX))
            })
            .await
    }
}

/// Satır → [`Episode`] dönüşümü (kolon sırası SELECT'lerle senkron).
fn row_to_episode(row: &rusqlite::Row<'_>) -> rusqlite::Result<Episode> {
    let id_text: String = row.get(0)?;
    let session_id: Option<String> = row.get(1)?;
    let turn: Option<i64> = row.get(2)?;
    let source_kind: String = row.get(3)?;
    let source_detail: String = row.get(4)?;
    let tier_raw: i64 = row.get(5)?;
    let score: f32 = row.get(6)?;
    let status_text: String = row.get(7)?;
    let content: String = row.get(8)?;
    let importance: f64 = row.get(9)?;
    let access_count: i64 = row.get(10)?;
    let created_at: i64 = row.get(11)?;
    let updated_at: i64 = row.get(12)?;
    let last_accessed_at: i64 = row.get(13)?;
    let expires_at: Option<i64> = row.get(14)?;

    let source = MemorySource::from_cols(&source_kind, &source_detail).map_err(|err| {
        rusqlite::Error::FromSqlConversionFailure(3, rusqlite::types::Type::Text, Box::new(err))
    })?;
    let tier = ConfidenceTier::from_i64(tier_raw).map_err(|err| {
        rusqlite::Error::FromSqlConversionFailure(5, rusqlite::types::Type::Integer, Box::new(err))
    })?;
    let status = MemoryStatus::parse(&status_text).map_err(|err| {
        rusqlite::Error::FromSqlConversionFailure(7, rusqlite::types::Type::Text, Box::new(err))
    })?;

    let id = uuid::Uuid::parse_str(&id_text).map_err(|err| {
        rusqlite::Error::FromSqlConversionFailure(0, rusqlite::types::Type::Text, Box::new(err))
    })?;

    Ok(Episode {
        id: MemoryId::from(id),
        provenance: Provenance {
            source,
            confidence: Confidence { tier, score },
            session_id,
            turn,
        },
        status,
        content,
        importance,
        lifecycle: Lifecycle {
            created_at,
            updated_at,
            last_accessed_at,
            access_count: u64::try_from(access_count).unwrap_or(0),
            expires_at,
        },
    })
}

/// `query_map` satırlarını `Vec<T>`'e toplar (SQLite hatası yükseltilerek).
fn collect_rows<T>(
    rows: rusqlite::MappedRows<'_, impl FnMut(&rusqlite::Row<'_>) -> rusqlite::Result<T>>,
) -> MemResult<Vec<T>> {
    let mut out = Vec::new();
    for row in rows {
        out.push(row?);
    }
    Ok(out)
}
