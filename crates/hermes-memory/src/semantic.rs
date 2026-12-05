//! L3 — Semantic Memory port'u ve SQLite uygulaması.
//!
//! docs/06 §4.1 L3 profili: entity/fact KV + triple ilişki tabloları;
//! otomatik silme yok; önem tekrarlayan referanslarla pekişir.
//!
//! **Yazma kapısı:** tüm yazma metotları [`crate::gate::WriteGrant`] ister.
//! Bu izin yalnız onay kapısı ([`crate::gate`]) tarafından üretilebilir
//! (private constructor) — "arka kapıdan onaysız semantic yazım" tip
//! düzeyinde imkânsızdır. Okuma metotları kapısızdır.

use async_trait::async_trait;
use rusqlite::params;

use crate::db::{fts_query, fts_remove_tx, fts_upsert_tx};
use crate::error::{MemResult, MemoryError};
use crate::gate::WriteGrant;
use crate::ids::{EntityId, FactId, MemoryId, RelationId};
use crate::provenance::{
    Confidence, ConfidenceTier, MemorySource, NewProvenance, Provenance, default_importance,
    initial_status, validate_provenance,
};
use crate::record::{Entity, Fact, Lifecycle, MemoryStatus, Relation};
use crate::time::unix_millis;

/// FTS5 kayıt türü etiketi: fact gövdeleri bu etiketle indekslenir.
pub(crate) const FTS_KIND_FACT: &str = "fact";

/// Yeni entity yazım taslağı (`kind`, `name` zorunlu; ad normalize edilir).
#[derive(Debug, Clone, PartialEq)]
pub struct NewEntity {
    /// Varlık türü (`person`, `project`, `tool`, `concept`, …).
    pub kind: String,
    /// Görünen ad (boş olamaz).
    pub name: String,
    /// Provenance + önem + damga taslağı.
    pub meta: NewProvenance,
}

impl NewEntity {
    /// Tür + ad + provenance taslağı.
    #[must_use]
    pub fn new(kind: impl Into<String>, name: impl Into<String>, meta: NewProvenance) -> Self {
        Self {
            kind: kind.into(),
            name: name.into(),
            meta,
        }
    }
}

/// Yeni fact yazım taslağı.
#[derive(Debug, Clone, PartialEq)]
pub struct NewFact {
    /// Oluğun bağlı olduğu varlık kimliği.
    pub entity: EntityId,
    /// Oluğun metni (boş olamaz; FTS5 indekslenir).
    pub content: String,
    /// Provenance + önem + damga taslağı.
    pub meta: NewProvenance,
}

impl NewFact {
    /// Varlık + metin + provenance taslağı.
    #[must_use]
    pub fn new(entity: EntityId, content: impl Into<String>, meta: NewProvenance) -> Self {
        Self {
            entity,
            content: content.into(),
            meta,
        }
    }
}

/// Yeni triple yazım taslağı: `subject --predicate--> object`.
///
/// Subject/object **ad+tür** ile verilir; yazım sırasında çözülür/oluşturulur
/// (resolve-or-create) — tek grant ile iki entity upsert'i + relation insert
/// atomik amaca hizmet eder.
#[derive(Debug, Clone, PartialEq)]
pub struct NewRelation {
    /// Özne (tür, ad).
    pub subject: (String, String),
    /// Predicate (`works_on`, `prefers`, …; boş olamaz).
    pub predicate: String,
    /// Nesne (tür, ad).
    pub object: (String, String),
    /// Provenance + önem + damga taslağı.
    pub meta: NewProvenance,
}

/// Fact keyword arama sonucu.
#[derive(Debug, Clone, PartialEq)]
pub struct FactHit {
    /// Eşleşen oluğun kimliği.
    pub fact_id: FactId,
    /// SQLite `bm25()` ham skoru (negatif; daha negatif = daha iyi).
    pub bm25: f64,
}

/// L3 semantic store port'u (docs/06 `MemoryStore` + `GraphLayer`'ın v0
/// birleşimi). Uygulama: [`SqliteSemantic`].
///
/// Yazma metotları [`WriteGrant`] ister; bu trait'i doğrudan tüketen hiçbir
/// kod onaysız semantic yazamaz. Onaylı akış: [`crate::gate::ApprovalGate`]
/// → grant → buradaki yazma.
#[async_trait]
pub trait SemanticStore: Send + Sync {
    /// Varlık ekler/günceller (dedup: `UNIQUE(kind, norm_name)`).
    ///
    /// Aynı (kind, normalize-ad) çifti ikinci kez gelirse **aynı varlık**
    /// döner ve önemi pekişir (`importance = max(eski, yeni)` —
    /// docs/06 §9.3 higher-tier kazanır kuralının KV karşılığı).
    ///
    /// # Errors
    /// [`MemoryError::InvalidProvenance`], [`MemoryError::InvalidInput`],
    /// [`MemoryError::Sqlite`].
    async fn put_entity(&self, draft: &NewEntity, grant: &WriteGrant) -> MemResult<Entity>;

    /// Oluğ yazar (fact + FTS satırı tek transaction'da).
    ///
    /// # Errors
    /// [`MemoryError::InvalidProvenance`], [`MemoryError::InvalidInput`],
    /// [`MemoryError::NotFound`] (entity yok), [`MemoryError::Sqlite`].
    async fn put_fact(&self, draft: &NewFact, grant: &WriteGrant) -> MemResult<Fact>;

    /// Triple yazar: subject/object yoksa oluşturulur, sonra relation eklenir.
    ///
    /// Aynı (subject, predicate, object) triple ikinci kez gelirse yeni
    /// kayıt açılır (çelişki çözümü Phase 2→3'te versiyonlama ile gelir;
    /// v0 geçmişi korur — docs/06 §9.3 çelişki kuralının muhafazakâr hali).
    ///
    /// # Errors
    /// [`MemoryError::InvalidProvenance`], [`MemoryError::InvalidInput`],
    /// [`MemoryError::Sqlite`].
    async fn put_relation(&self, draft: &NewRelation, grant: &WriteGrant) -> MemResult<Relation>;

    /// Normalize ad + tür ile varlık bulur (dedup kimliği).
    ///
    /// # Errors
    /// [`MemoryError::Sqlite`], [`MemoryError::Decode`].
    async fn entity_by_name(&self, kind: &str, name: &str) -> MemResult<Option<Entity>>;

    /// Bir varlığın oluğları (yeni→eski).
    ///
    /// # Errors
    /// [`MemoryError::Sqlite`], [`MemoryError::Decode`].
    async fn facts_of(&self, entity: &EntityId, limit: usize) -> MemResult<Vec<Fact>>;

    /// Bir varlığın ilişkileri (hem özne hem nesne yönünden).
    ///
    /// # Errors
    /// [`MemoryError::Sqlite`], [`MemoryError::Decode`].
    async fn relations_of(&self, entity: &EntityId, limit: usize) -> MemResult<Vec<Relation>>;

    /// Fact keyword araması (FTS5); en iyi `limit` eşleşme.
    ///
    /// # Errors
    /// [`MemoryError::Sqlite`], [`MemoryError::Decode`].
    async fn keyword_search(&self, query: &str, limit: usize) -> MemResult<Vec<FactHit>>;

    /// Kimlikle oluğ; yoksa `Ok(None)`.
    ///
    /// # Errors
    /// [`MemoryError::Sqlite`], [`MemoryError::Decode`].
    async fn fact(&self, id: &FactId) -> MemResult<Option<Fact>>;

    /// Fact erişim damgası (retrieval touch → pekiştirme girdisi).
    ///
    /// # Errors
    /// [`MemoryError::Sqlite`].
    async fn touch_fact(&self, id: &FactId, now: i64) -> MemResult<()>;

    /// Durum filtresiyle fact listesi (decay pass ve retrieval adayı için).
    ///
    /// # Errors
    /// [`MemoryError::Sqlite`], [`MemoryError::Decode`].
    async fn facts_by_status(&self, status: MemoryStatus, limit: usize) -> MemResult<Vec<Fact>>;

    /// Fact durum güncelleme (decay pass arşivlemesi). `Retired` geçişinde
    /// FTS satırı kaldırılır.
    ///
    /// Kayıt yoksa [`MemoryError::NotFound`].
    ///
    /// # Errors
    /// [`MemoryError::NotFound`], [`MemoryError::Sqlite`].
    async fn set_fact_status(&self, id: &FactId, status: MemoryStatus, now: i64) -> MemResult<()>;

    /// Toplam fact sayısı.
    ///
    /// # Errors
    /// [`MemoryError::Sqlite`].
    async fn fact_count(&self) -> MemResult<u64>;
}

/// [`SemanticStore`] trait'inin SQLite uygulaması; [`crate::db::MemoryDb`]
/// üzerinden elde edilir (`db.semantic()`).
#[derive(Debug, Clone)]
pub struct SqliteSemantic {
    pub(crate) handle: std::sync::Arc<crate::db::MemoryDbHandle>,
}

/// Görünen adı normalize eder: trim + lowercase (Unicode basit katlama,
/// `to_lowercase` ile) — dedup anahtarı `norm_name` budur.
#[must_use]
pub fn normalize_name(name: &str) -> String {
    name.trim().to_lowercase()
}

/// Fakültatif fabrikanın ortak damgası: taslaktan damga çözer.
fn resolve_created_at(meta: &NewProvenance) -> i64 {
    meta.created_at.unwrap_or_else(unix_millis)
}

#[async_trait]
impl SemanticStore for SqliteSemantic {
    async fn put_entity(&self, draft: &NewEntity, _grant: &WriteGrant) -> MemResult<Entity> {
        validate_provenance(&draft.meta.provenance)?;
        if draft.name.trim().is_empty() {
            return Err(MemoryError::InvalidInput(
                "entity adı boş olamaz".to_owned(),
            ));
        }
        if draft.kind.trim().is_empty() {
            return Err(MemoryError::InvalidInput(
                "entity türü boş olamaz".to_owned(),
            ));
        }

        let tier = draft.meta.provenance.confidence.tier;
        let importance = draft
            .meta
            .importance
            .unwrap_or_else(|| default_importance(tier));
        let now = resolve_created_at(&draft.meta);
        let norm = normalize_name(&draft.name);
        let kind = draft.kind.clone();
        let name = draft.name.clone();
        let prov = draft.meta.provenance.clone();
        let importance = importance.clamp(0.0, 1.0);

        self.handle
            .with(move |conn| {
                let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
                // Önce mevcut varlık bakılır (dedup); varsa önem pekişir.
                let existing: Option<(String, f64)> = tx
                    .query_row(
                        "SELECT id, importance FROM entities WHERE kind = ?1 AND norm_name = ?2",
                        params![kind, norm],
                        |row| Ok((row.get::<_, String>(0)?, row.get::<_, f64>(1)?)),
                    )
                    .map(Some)
                    .or_else(|err| match err {
                        rusqlite::Error::QueryReturnedNoRows => Ok(None),
                        other => Err(other),
                    })?;

                let entity = match existing {
                    Some((id_text, old_importance)) => {
                        let reinforced = old_importance.max(importance);
                        tx.execute(
                            "UPDATE entities
                             SET importance = ?2, updated_at = ?3, last_accessed_at = ?3
                             WHERE id = ?1",
                            params![id_text, reinforced, now],
                        )?;
                        load_entity(&tx, &EntityId::from(
                            uuid::Uuid::parse_str(&id_text).map_err(uuid_error(0))?,
                        ))?
                    }
                    None => {
                        let id = EntityId::new();
                        tx.execute(
                            "INSERT INTO entities
                                (id, kind, name, norm_name, importance, source_kind,
                                 source_detail, tier, score, session_id, turn, access_count,
                                 created_at, updated_at, last_accessed_at)
                             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, 0, ?12, ?12, ?12)",
                            params![
                                id.to_string(),
                                kind,
                                name,
                                norm,
                                importance,
                                prov.source.kind(),
                                prov.source.detail(),
                                prov.confidence.tier.as_i64(),
                                prov.confidence.score,
                                prov.session_id,
                                prov.turn,
                                now,
                            ],
                        )?;
                        Entity {
                            id,
                            kind: kind.clone(),
                            name: name.clone(),
                            provenance: prov.clone(),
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
                };
                tx.commit()?;
                Ok(entity)
            })
            .await
    }

    async fn put_fact(&self, draft: &NewFact, grant: &WriteGrant) -> MemResult<Fact> {
        validate_provenance(&draft.meta.provenance)?;
        if draft.content.trim().is_empty() {
            return Err(MemoryError::InvalidInput(
                "oluğ metni boş olamaz".to_owned(),
            ));
        }
        let _ = grant; // kapı sözleşmesi: izin var ama değer taşımaz

        let tier = draft.meta.provenance.confidence.tier;
        let importance = draft
            .meta
            .importance
            .unwrap_or_else(|| default_importance(tier));
        let importance = importance.clamp(0.0, 1.0);
        let status = initial_status(tier);
        let now = resolve_created_at(&draft.meta);
        let entity = draft.entity;
        let content = draft.content.clone();
        let prov = draft.meta.provenance.clone();
        let expires_at: Option<i64> = None;

        self.handle
            .with(move |conn| {
                let tx =
                    conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
                let fact = insert_fact(
                    &tx, entity, prov, status, content, importance, now, expires_at,
                )?;
                tx.commit()?;
                Ok(fact)
            })
            .await
    }

    async fn put_relation(&self, draft: &NewRelation, grant: &WriteGrant) -> MemResult<Relation> {
        validate_provenance(&draft.meta.provenance)?;
        if draft.predicate.trim().is_empty() {
            return Err(MemoryError::InvalidInput("predicate boş olamaz".to_owned()));
        }
        if draft.subject.1.trim().is_empty() || draft.object.1.trim().is_empty() {
            return Err(MemoryError::InvalidInput(
                "triple taraf adları boş olamaz".to_owned(),
            ));
        }
        let _ = grant;

        let prov = draft.meta.provenance.clone();
        let now = resolve_created_at(&draft.meta);
        let subject = draft.subject.clone();
        let object = draft.object.clone();
        let predicate = draft.predicate.clone();

        self.handle
            .with(move |conn| {
                let tx =
                    conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
                let subject_id = resolve_or_insert_entity(&tx, &subject.0, &subject.1, &prov, now)?;
                let object_id = resolve_or_insert_entity(&tx, &object.0, &object.1, &prov, now)?;

                let id = RelationId::new();
                tx.execute(
                    "INSERT INTO relations
                        (id, subject_id, predicate, object_id, source_kind, source_detail,
                         tier, score, session_id, turn, status, created_at, valid_until)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, NULL)",
                    params![
                        id.to_string(),
                        subject_id.to_string(),
                        predicate,
                        object_id.to_string(),
                        prov.source.kind(),
                        prov.source.detail(),
                        prov.confidence.tier.as_i64(),
                        prov.confidence.score,
                        prov.session_id,
                        prov.turn,
                        initial_status(prov.confidence.tier).as_str(),
                        now,
                    ],
                )?;
                tx.commit()?;

                Ok(Relation {
                    id,
                    subject: subject_id,
                    predicate: predicate.clone(),
                    object: object_id,
                    provenance: prov.clone(),
                    status: initial_status(prov.confidence.tier),
                    created_at: now,
                    valid_until: None,
                })
            })
            .await
    }

    async fn entity_by_name(&self, kind: &str, name: &str) -> MemResult<Option<Entity>> {
        let kind = kind.to_owned();
        let norm = normalize_name(name);
        self.handle
            .with(move |conn| {
                let found = conn
                    .query_row(
                        "SELECT id FROM entities WHERE kind = ?1 AND norm_name = ?2",
                        params![kind, norm],
                        |row| row.get::<_, String>(0),
                    )
                    .map(Some)
                    .or_else(|err| match err {
                        rusqlite::Error::QueryReturnedNoRows => Ok(None),
                        other => Err(other),
                    })?;
                match found {
                    Some(id_text) => Ok(Some(load_entity(
                        conn,
                        &EntityId::from(uuid::Uuid::parse_str(&id_text).map_err(uuid_error(0))?),
                    )?)),
                    None => Ok(None),
                }
            })
            .await
    }

    async fn facts_of(&self, entity: &EntityId, limit: usize) -> MemResult<Vec<Fact>> {
        let entity = entity.to_string();
        self.handle
            .with(move |conn| {
                let mut stmt = conn.prepare(
                    "SELECT id, entity_id, source_kind, source_detail, tier, score, session_id,
                            turn, status, content, importance, access_count, created_at,
                            updated_at, last_accessed_at, expires_at
                     FROM facts
                     WHERE entity_id = ?1
                     ORDER BY created_at DESC, id ASC
                     LIMIT ?2",
                )?;
                let rows = stmt.query_map(
                    params![entity, i64::try_from(limit).unwrap_or(i64::MAX)],
                    row_to_fact,
                )?;
                collect(rows)
            })
            .await
    }

    async fn relations_of(&self, entity: &EntityId, limit: usize) -> MemResult<Vec<Relation>> {
        let entity = entity.to_string();
        self.handle
            .with(move |conn| {
                let mut stmt = conn.prepare(
                    "SELECT id, subject_id, predicate, object_id, source_kind, source_detail,
                            tier, score, session_id, turn, status, created_at, valid_until
                     FROM relations
                     WHERE subject_id = ?1 OR object_id = ?1
                     ORDER BY created_at DESC, id ASC
                     LIMIT ?2",
                )?;
                let rows = stmt.query_map(
                    params![entity, i64::try_from(limit).unwrap_or(i64::MAX)],
                    row_to_relation,
                )?;
                collect(rows)
            })
            .await
    }

    async fn keyword_search(&self, query: &str, limit: usize) -> MemResult<Vec<FactHit>> {
        let Some(match_expr) = fts_query(query) else {
            return Ok(Vec::new());
        };
        self.handle
            .with(move |conn| {
                let mut stmt = conn.prepare(
                    "SELECT ref_id, bm25(memory_fts)
                     FROM memory_fts
                     WHERE memory_fts MATCH ?1 AND ref_kind = ?2
                     ORDER BY bm25(memory_fts) ASC, ref_id ASC
                     LIMIT ?3",
                )?;
                let rows = stmt.query_map(
                    params![
                        match_expr,
                        FTS_KIND_FACT,
                        i64::try_from(limit).unwrap_or(i64::MAX)
                    ],
                    |row| {
                        let id_text: String = row.get(0)?;
                        let bm25: f64 = row.get(1)?;
                        Ok((
                            FactId::from(uuid::Uuid::parse_str(&id_text).map_err(uuid_error(0))?),
                            bm25,
                        ))
                    },
                )?;
                let mut hits = Vec::new();
                for row in rows {
                    let (fact_id, bm25) = row?;
                    hits.push(FactHit { fact_id, bm25 });
                }
                Ok(hits)
            })
            .await
    }

    async fn touch_fact(&self, id: &FactId, now: i64) -> MemResult<()> {
        let id = id.to_string();
        self.handle
            .with(move |conn| {
                conn.execute(
                    "UPDATE facts
                     SET access_count = access_count + 1, last_accessed_at = ?2
                     WHERE id = ?1",
                    params![id, now],
                )?;
                Ok(())
            })
            .await
    }

    async fn fact(&self, id: &FactId) -> MemResult<Option<Fact>> {
        let id = id.to_string();
        self.handle
            .with(move |conn| {
                let mut stmt = conn.prepare(
                    "SELECT id, entity_id, source_kind, source_detail, tier, score, session_id,
                            turn, status, content, importance, access_count, created_at,
                            updated_at, last_accessed_at, expires_at
                     FROM facts WHERE id = ?1",
                )?;
                let mut rows = stmt.query_map(params![id], row_to_fact)?;
                match rows.next() {
                    Some(row) => Ok(Some(row?)),
                    None => Ok(None),
                }
            })
            .await
    }

    async fn set_fact_status(&self, id: &FactId, status: MemoryStatus, now: i64) -> MemResult<()> {
        let fact_id = *id;
        let id = id.to_string();
        let status_text = status.as_str().to_owned();
        self.handle
            .with(move |conn| {
                let tx =
                    conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
                let changed = tx.execute(
                    "UPDATE facts SET status = ?2, updated_at = ?3 WHERE id = ?1",
                    params![id, status_text, now],
                )?;
                if changed == 0 {
                    return Err(MemoryError::NotFound(format!("fact: {id}")));
                }
                if status == MemoryStatus::Retired {
                    fts_remove_tx(&tx, &MemoryId::from(fact_id.0))?;
                }
                tx.commit()?;
                Ok(())
            })
            .await
    }

    async fn facts_by_status(&self, status: MemoryStatus, limit: usize) -> MemResult<Vec<Fact>> {
        let status_text = status.as_str().to_owned();
        self.handle
            .with(move |conn| {
                let mut stmt = conn.prepare(
                    "SELECT id, entity_id, source_kind, source_detail, tier, score, session_id,
                            turn, status, content, importance, access_count, created_at,
                            updated_at, last_accessed_at, expires_at
                     FROM facts
                     WHERE status = ?1
                     ORDER BY created_at ASC, id ASC
                     LIMIT ?2",
                )?;
                let rows = stmt.query_map(
                    params![status_text, i64::try_from(limit).unwrap_or(i64::MAX)],
                    row_to_fact,
                )?;
                collect(rows)
            })
            .await
    }

    async fn fact_count(&self) -> MemResult<u64> {
        self.handle
            .with(move |conn| {
                let count: i64 =
                    conn.query_row("SELECT COUNT(*) FROM facts", [], |row| row.get(0))?;
                Ok(u64::try_from(count).unwrap_or(u64::MAX))
            })
            .await
    }
}

// ---------------------------------------------------------------------------
// İç yardımcılar — aynı transaction içinde satır yazımı/okuma.
// ---------------------------------------------------------------------------

/// uuid çözümleme hatasını `FromSqlConversionFailure`'a sarar.
fn uuid_error(column: usize) -> impl FnOnce(uuid::Error) -> rusqlite::Error {
    move |err| {
        rusqlite::Error::FromSqlConversionFailure(
            column,
            rusqlite::types::Type::Text,
            Box::new(err),
        )
    }
}

/// Varlık tablosuna yeni satır yazar ve `Entity` döner.
fn insert_entity(
    tx: &rusqlite::Transaction<'_>,
    kind: &str,
    name: &str,
    prov: &Provenance,
    importance: f64,
    now: i64,
) -> MemResult<Entity> {
    let id = EntityId::new();
    let norm = normalize_name(name);
    tx.execute(
        "INSERT INTO entities
            (id, kind, name, norm_name, importance, source_kind, source_detail, tier, score,
             session_id, turn, access_count, created_at, updated_at, last_accessed_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, 0, ?12, ?12, ?12)",
        params![
            id.to_string(),
            kind,
            name,
            norm,
            importance,
            prov.source.kind(),
            prov.source.detail(),
            prov.confidence.tier.as_i64(),
            prov.confidence.score,
            prov.session_id,
            prov.turn,
            now,
        ],
    )?;
    Ok(Entity {
        id,
        kind: kind.to_owned(),
        name: name.to_owned(),
        provenance: prov.clone(),
        importance,
        lifecycle: Lifecycle {
            created_at: now,
            updated_at: now,
            last_accessed_at: now,
            access_count: 0,
            expires_at: None,
        },
    })
}

/// Varlığı ad+türle çözer; yoksa provenance'la oluşturur.
fn resolve_or_insert_entity(
    tx: &rusqlite::Transaction<'_>,
    kind: &str,
    name: &str,
    prov: &Provenance,
    now: i64,
) -> MemResult<EntityId> {
    let norm = normalize_name(name);
    let existing: Option<String> = tx
        .query_row(
            "SELECT id FROM entities WHERE kind = ?1 AND norm_name = ?2",
            params![kind, norm],
            |row| row.get(0),
        )
        .map(Some)
        .or_else(|err| match err {
            rusqlite::Error::QueryReturnedNoRows => Ok(None),
            other => Err(other),
        })?;
    match existing {
        Some(id_text) => Ok(EntityId::from(
            uuid::Uuid::parse_str(&id_text).map_err(uuid_error(0))?,
        )),
        None => Ok(insert_entity(tx, kind, name, prov, 0.5, now)?.id),
    }
}

/// Fact satırı + FTS gövdesini tek transaction içinde yazar.
#[allow(clippy::too_many_arguments)]
fn insert_fact(
    tx: &rusqlite::Transaction<'_>,
    entity: EntityId,
    prov: Provenance,
    status: MemoryStatus,
    content: String,
    importance: f64,
    now: i64,
    expires_at: Option<i64>,
) -> MemResult<Fact> {
    let id = FactId::new();
    tx.execute(
        "INSERT INTO facts
            (id, entity_id, source_kind, source_detail, tier, score, session_id, turn,
             status, content, importance, access_count, created_at, updated_at,
             last_accessed_at, expires_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, 0, ?12, ?12, ?12, ?13)",
        params![
            id.to_string(),
            entity.to_string(),
            prov.source.kind(),
            prov.source.detail(),
            prov.confidence.tier.as_i64(),
            prov.confidence.score,
            prov.session_id,
            prov.turn,
            status.as_str(),
            content,
            importance,
            now,
            expires_at,
        ],
    )?;
    let memory_id = MemoryId::from(id.0);
    fts_upsert_tx(tx, FTS_KIND_FACT, &memory_id, &content)?;

    Ok(Fact {
        id,
        entity,
        provenance: prov,
        status,
        content,
        importance,
        lifecycle: Lifecycle {
            created_at: now,
            updated_at: now,
            last_accessed_at: now,
            access_count: 0,
            expires_at,
        },
    })
}

/// Tek varlık yükler; yoksa `NotFound`.
fn load_entity(conn: &rusqlite::Connection, id: &EntityId) -> MemResult<Entity> {
    let row = conn
        .query_row(
            "SELECT id, kind, name, importance, source_kind, source_detail, tier, score,
                    session_id, turn, access_count, created_at, updated_at, last_accessed_at
             FROM entities WHERE id = ?1",
            params![id.to_string()],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, f64>(3)?,
                    row.get::<_, String>(4)?,
                    row.get::<_, String>(5)?,
                    row.get::<_, i64>(6)?,
                    row.get::<_, f32>(7)?,
                    row.get::<_, Option<String>>(8)?,
                    row.get::<_, Option<i64>>(9)?,
                    row.get::<_, i64>(10)?,
                    row.get::<_, i64>(11)?,
                    row.get::<_, i64>(12)?,
                    row.get::<_, i64>(13)?,
                ))
            },
        )
        .map_err(|err| match err {
            rusqlite::Error::QueryReturnedNoRows => MemoryError::NotFound(format!("entity: {id}")),
            other => other.into(),
        })?;

    let (
        id_text,
        kind,
        name,
        importance,
        source_kind,
        source_detail,
        tier_raw,
        score,
        session_id,
        turn,
        access_count,
        created_at,
        updated_at,
        last_accessed_at,
    ) = row;

    Ok(Entity {
        id: EntityId::from(uuid::Uuid::parse_str(&id_text).map_err(uuid_error(0))?),
        kind,
        name,
        provenance: Provenance {
            source: MemorySource::from_cols(&source_kind, &source_detail)?,
            confidence: Confidence {
                tier: ConfidenceTier::from_i64(tier_raw)?,
                score,
            },
            session_id,
            turn,
        },
        importance,
        lifecycle: Lifecycle {
            created_at,
            updated_at,
            last_accessed_at,
            access_count: u64::try_from(access_count).unwrap_or(0),
            expires_at: None,
        },
    })
}

/// Satır → [`Fact`] dönüşümü (kolon sırası SELECT'lerle senkron).
fn row_to_fact(row: &rusqlite::Row<'_>) -> rusqlite::Result<Fact> {
    let id: String = row.get(0)?;
    let entity: String = row.get(1)?;
    let source_kind: String = row.get(2)?;
    let source_detail: String = row.get(3)?;
    let tier_raw: i64 = row.get(4)?;
    let score: f32 = row.get(5)?;
    let session_id: Option<String> = row.get(6)?;
    let turn: Option<i64> = row.get(7)?;
    let status_text: String = row.get(8)?;
    let content: String = row.get(9)?;
    let importance: f64 = row.get(10)?;
    let access_count: i64 = row.get(11)?;
    let created_at: i64 = row.get(12)?;
    let updated_at: i64 = row.get(13)?;
    let last_accessed_at: i64 = row.get(14)?;
    let expires_at: Option<i64> = row.get(15)?;

    let source = MemorySource::from_cols(&source_kind, &source_detail).map_err(|err| {
        rusqlite::Error::FromSqlConversionFailure(2, rusqlite::types::Type::Text, Box::new(err))
    })?;
    let tier = ConfidenceTier::from_i64(tier_raw).map_err(|err| {
        rusqlite::Error::FromSqlConversionFailure(4, rusqlite::types::Type::Integer, Box::new(err))
    })?;
    let status = MemoryStatus::parse(&status_text).map_err(|err| {
        rusqlite::Error::FromSqlConversionFailure(8, rusqlite::types::Type::Text, Box::new(err))
    })?;

    Ok(Fact {
        id: FactId::from(uuid::Uuid::parse_str(&id).map_err(uuid_error(0))?),
        entity: EntityId::from(uuid::Uuid::parse_str(&entity).map_err(uuid_error(1))?),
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

/// Satır → [`Relation`] dönüşümü (kolon sırası SELECT'lerle senkron).
fn row_to_relation(row: &rusqlite::Row<'_>) -> rusqlite::Result<Relation> {
    let id: String = row.get(0)?;
    let subject: String = row.get(1)?;
    let predicate: String = row.get(2)?;
    let object: String = row.get(3)?;
    let source_kind: String = row.get(4)?;
    let source_detail: String = row.get(5)?;
    let tier_raw: i64 = row.get(6)?;
    let score: f32 = row.get(7)?;
    let session_id: Option<String> = row.get(8)?;
    let turn: Option<i64> = row.get(9)?;
    let status_text: String = row.get(10)?;
    let created_at: i64 = row.get(11)?;
    let valid_until: Option<i64> = row.get(12)?;

    let source = MemorySource::from_cols(&source_kind, &source_detail).map_err(|err| {
        rusqlite::Error::FromSqlConversionFailure(4, rusqlite::types::Type::Text, Box::new(err))
    })?;
    let tier = ConfidenceTier::from_i64(tier_raw).map_err(|err| {
        rusqlite::Error::FromSqlConversionFailure(6, rusqlite::types::Type::Integer, Box::new(err))
    })?;
    let status = MemoryStatus::parse(&status_text).map_err(|err| {
        rusqlite::Error::FromSqlConversionFailure(10, rusqlite::types::Type::Text, Box::new(err))
    })?;

    Ok(Relation {
        id: RelationId::from(uuid::Uuid::parse_str(&id).map_err(uuid_error(0))?),
        subject: EntityId::from(uuid::Uuid::parse_str(&subject).map_err(uuid_error(1))?),
        predicate,
        object: EntityId::from(uuid::Uuid::parse_str(&object).map_err(uuid_error(3))?),
        provenance: Provenance {
            source,
            confidence: Confidence { tier, score },
            session_id,
            turn,
        },
        status,
        created_at,
        valid_until,
    })
}

/// `query_map` satırlarını `Vec<T>`'e toplar.
fn collect<T>(
    mut rows: rusqlite::MappedRows<'_, impl FnMut(&rusqlite::Row<'_>) -> rusqlite::Result<T>>,
) -> MemResult<Vec<T>> {
    let mut out = Vec::new();
    for row in &mut rows {
        out.push(row?);
    }
    Ok(out)
}
