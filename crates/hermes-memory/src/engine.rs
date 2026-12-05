//! Memory Engine orkestrasyonu: L1/L2/L3'ü tek paylaşılan serviste birleştirir.
//!
//! Sorumluluklar (docs/06 §3):
//! * **L1** [`WorkingMemory`]: aktif turn ring buffer'ı.
//! * **L2** [`EpisodeStore`]: SQLite + FTS5 episodik yazım.
//! * **L3** [`SemanticStore`]: onay kapısından geçen semantic yazım.
//! * **Retrieval**: [`crate::retrieval`] füzyonuyla L2+L3 üzerinde hibrit
//!   arama; sonuçlarda provenance etiketi (`unverified`) korunur.
//! * **Decay**: pure sönümleme ([`crate::decay`]) + periyodik bakım task'ı.
//!
//! Engine paylaşımlı servistir: tüm API'ler `&self` ve clone-edilebilir
//! (`Arc` alanlar); agent loop/tool executor/context builder aynı örneğe
//! erişir.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use crate::db::MemoryDb;
use crate::decay::{self, DecayConfig, DecayReport};
use crate::episodes::{EpisodeStore, KeywordHit, NewEpisode};
use crate::error::{MemResult, MemoryError};
use crate::gate::{ApprovalGate, ApprovalPolicy, SemanticIntent, WriteGrant};
use crate::ids::{EntityId, FactId, MemoryId, RelationId};
use crate::provenance::{
    ConfidenceTier, MemorySource, NewProvenance, Provenance, default_importance,
    validate_provenance, validate_write_provenance,
};
use crate::record::MemoryStatus;
use crate::retrieval::{Candidate, RetrievalWeights};
use crate::semantic::{NewEntity, NewFact, NewRelation, SemanticStore};
use crate::time::{age_days, unix_millis};
use crate::working::{WorkingItem, WorkingMemory};

/// Onaysız adayın arşivleme TTL'i (gün) — docs/06 §9.1 (c): "7 gün onaysız
/// → Archived (retrieval'da görünmez, veri durur)".
pub const CANDIDATE_TTL_DAYS: f64 = 7.0;

/// Engine ayarları; makul varsayılanlar [`MemoryConfig::default`].
#[derive(Debug, Clone)]
pub struct MemoryConfig {
    /// L1 ring kapasitesi.
    pub working_capacity: usize,
    /// Retrieval ağırlıkları.
    pub weights: RetrievalWeights,
    /// Recency kanalı yarı ömrü (gün).
    pub recency_half_life_days: f64,
    /// Decay (importance sönümü) ayarları.
    pub decay: DecayConfig,
    /// Onay politikası.
    pub approval: ApprovalPolicy,
    /// Retrieve sırasında FTS aday havuzu boyutu (keyword kanalı).
    pub keyword_pool: usize,
    /// Retrieve sırasında tazelik aday havuzu boyutu (recency kanalı).
    pub recency_pool: usize,
}

impl MemoryConfig {
    /// Varsayılan profil.
    #[must_use]
    pub const fn default_profile() -> Self {
        Self {
            working_capacity: 64,
            weights: RetrievalWeights::balanced(),
            recency_half_life_days: 14.0,
            decay: DecayConfig {
                half_life_days: 30.0,
                access_saturation: 8,
            },
            approval: ApprovalPolicy::Auto,
            keyword_pool: 12,
            recency_pool: 12,
        }
    }
}

impl Default for MemoryConfig {
    fn default() -> Self {
        Self::default_profile()
    }
}

/// Füzyon sonucu tek hafıza adayı: episode **veya** fact.
///
/// `unverified` etiketi provenance tier'ından türetilir — doğrulanmamış
/// çıkarım retrieval'da "unverified" taşır (docs/06 §9.4); tüketici bunu
/// modele açıkça raporlamak zorundadır.
#[derive(Debug, Clone, PartialEq)]
pub struct ScoredMemory {
    /// Aday türü.
    pub kind: MemoryKind,
    /// Kalıcı kayıt kimliği (metin; episode/fact uzayları ortak UUID'dir).
    pub id: String,
    /// Kayıt içeriği.
    pub content: String,
    /// Füzyon skoru.
    pub score: f64,
    /// Kayıt önemi (decay uygulanmış etkin önem).
    pub effective_importance: f64,
    /// Doğrulanmamış çıkarım işareti (`tier <= Inferred`).
    pub unverified: bool,
    /// Provenance özeti (`kaynak_türü(kimlik)`).
    pub provenance_summary: String,
}

/// [`ScoredMemory::kind`] değerleri.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MemoryKind {
    /// L2 episodic kaydı.
    Episode,
    /// L3 oluğu.
    Fact,
}

/// Semantic yazım sonucu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SemanticWriteOutcome {
    /// Varlık yazıldı/güncellendi.
    Entity(EntityId),
    /// Oluğ yazıldı.
    Fact(FactId),
    /// Triple yazıldı.
    Relation(RelationId),
}

/// Memory engine: L1+L2+L3, onay kapısı, retrieval ve decay tek yüzeyde.
#[derive(Debug, Clone)]
pub struct MemoryEngine {
    working: Arc<WorkingMemory>,
    db: Arc<MemoryDb>,
    gate: Arc<ApprovalGate>,
    config: MemoryConfig,
}

impl MemoryEngine {
    /// SQLite DB üzerinde engine kurar.
    ///
    /// # Errors
    /// DB açılış/migration hataları [`MemoryError`] olarak döner.
    pub async fn open_sqlite(
        path: impl Into<std::path::PathBuf>,
        config: MemoryConfig,
    ) -> MemResult<Self> {
        let db = MemoryDb::open(path).await?;
        Ok(Self::from_db(Arc::new(db), config))
    }

    /// Bellek-içi DB üzerinde engine kurar (testler/offline).
    ///
    /// # Errors
    /// Pratikte hata vermez; yine de [`MemResult`] ile hizalıdır.
    pub fn open_in_memory(config: MemoryConfig) -> MemResult<Self> {
        let db = MemoryDb::open_in_memory()?;
        Ok(Self::from_db(Arc::new(db), config))
    }

    fn from_db(db: Arc<MemoryDb>, config: MemoryConfig) -> Self {
        let gate = ApprovalGate::new(config.approval);
        Self {
            working: Arc::new(WorkingMemory::new(config.working_capacity)),
            db,
            gate: Arc::new(gate),
            config,
        }
    }

    /// L1 working memory erişimi.
    #[must_use]
    pub fn working(&self) -> &Arc<WorkingMemory> {
        &self.working
    }

    /// L2 episode store erişimi (okuma/gelişmiş kullanım).
    #[must_use]
    pub fn episodes(&self) -> crate::episodes::SqliteEpisodes {
        self.db.episodes()
    }

    /// L3 semantic store erişimi (okuma; yazım [`Self::write_semantic`]'ten).
    #[must_use]
    pub fn semantic(&self) -> crate::semantic::SqliteSemantic {
        self.db.semantic()
    }

    /// Onay kapısı erişimi (pending listeleme/onay CLI'sı için).
    #[must_use]
    pub fn gate(&self) -> &Arc<ApprovalGate> {
        &self.gate
    }

    // -- L1 ------------------------------------------------------------------

    /// Aktif turn kırpığını L1'e yazar (kapasite doluysa en eski düşer).
    pub async fn observe_working(&self, item: WorkingItem) {
        let _evicted = self.working.push(item).await;
    }

    // -- L2 ------------------------------------------------------------------

    /// Episodik kayıt yazar (onay kapısından geçmez; L2 akışı onaysızdır —
    /// docs/06 §14 soru 4: onay yorgunluğu yalnız L3 terfileri hedefler).
    ///
    /// Provenance doğrulaması yine zorunludur: yanlış-provenance'lı yazım
    /// [`MemoryError::InvalidProvenance`] ile engellenir.
    ///
    /// # Errors
    /// [`MemoryError::InvalidProvenance`], [`MemoryError::InvalidInput`],
    /// [`MemoryError::Sqlite`].
    pub async fn record_episode(&self, draft: NewEpisode) -> MemResult<crate::record::Episode> {
        self.episodes().append(&draft).await
    }

    /// Episode'u geri çeker (retrieval'dan çıkar; veri durur).
    ///
    /// # Errors
    /// [`MemoryError::NotFound`], [`MemoryError::Sqlite`].
    pub async fn retire_episode(&self, id: &MemoryId) -> MemResult<()> {
        self.episodes()
            .set_status(id, MemoryStatus::Retired, unix_millis())
            .await
    }

    // -- L3 (onay kapılı) ----------------------------------------------------

    /// Semantic yazımın **tek** kapısı.
    ///
    /// * Provenance ilk-yazım kurallarıyla doğrulanır — yanlış-provenance'lı
    ///   yazım (boş kimlik, çıkarımın "doğrulanmış" işaretlenmesi)
    ///   [`MemoryError::InvalidProvenance`] ile engellenir.
    /// * [`ApprovalPolicy::Auto`]: doğrudan yazılır; doğrulanmamış tier
    ///   `Candidate` olur ve retrieval'da "unverified" taşır (invariant M-1).
    /// * [`ApprovalPolicy::RequireApproval`]: doğrulanmış kaynaklar (user/
    ///   tool) doğrudan yazılır; çıkarımlar pending kuyruğuna düşer ve
    ///   [`MemoryError::ApprovalRequired`] ile raporlanır. Onay
    ///   ([`Self::approve_pending`]) replay yazımı yapar ve kaydı
    ///   `Verified`/`Active` terfi ettirir.
    ///
    /// # Errors
    /// [`MemoryError::InvalidProvenance`], [`MemoryError::InvalidInput`],
    /// [`MemoryError::ApprovalRequired`], [`MemoryError::Sqlite`].
    pub async fn write_semantic(
        &self,
        intent: SemanticIntent,
        meta: NewProvenance,
    ) -> MemResult<SemanticWriteOutcome> {
        validate_write_provenance(&meta.provenance)?;
        ensure_intent_shape(&intent)?;

        let decision = self.gate.decide(meta.provenance.confidence.tier)?;
        if let Some(grant) = decision.grant {
            let outcome = self.apply_intent(&intent, &meta, &grant).await?;
            tracing::debug!(intent = %intent.summary(), path = "direct", "semantic yazım");
            return Ok(outcome);
        }

        let id = self.gate.stage(intent, meta.provenance.source.clone());
        tracing::info!(pending = %id, "semantic yazım onay bekliyor");
        Err(MemoryError::ApprovalRequired(id))
    }

    /// Pending semantic yazımı onaylar: replay eder ve kaydı doğrulanmış
    /// statüye terfi ettirir (tier `Verified`, durum `Active`). Kimlik
    /// bilinmiyorsa `Ok(None)`.
    ///
    /// # Errors
    /// Replay yazımının kendi hataları ([`MemoryError::Sqlite`] vb.).
    pub async fn approve_pending(
        &self,
        pending_id: &str,
    ) -> MemResult<Option<SemanticWriteOutcome>> {
        let Some((grant, pending)) = self.gate.approve(pending_id) else {
            return Ok(None);
        };

        // Onay, kaynağın güvenini terfi ettirir: kullanıcı doğruladı.
        // Köken (AgentInference) korunur — vekil (tier) değişir.
        let score = match pending.origin {
            MemorySource::UserStated { .. } => 1.0,
            _ => 0.8,
        };
        let approved_meta = NewProvenance {
            provenance: Provenance {
                source: pending.origin.clone(),
                confidence: crate::provenance::Confidence {
                    tier: ConfidenceTier::Verified,
                    score,
                },
                session_id: None,
                turn: None,
            },
            importance: Some(default_importance(ConfidenceTier::Verified)),
            created_at: None,
        };

        let outcome = self
            .apply_intent(&pending.intent, &approved_meta, &grant)
            .await?;
        tracing::info!(pending = %pending_id, "onaylı semantic yazım tamamlandı");
        Ok(Some(outcome))
    }

    /// Pending semantic yazımı reddeder: kuyruktan düşer, yazım oluşmaz.
    #[must_use]
    pub fn reject_pending(&self, pending_id: &str) -> bool {
        self.gate.reject(pending_id).is_some()
    }

    /// Niyeti izinle uygular (Auto/doğrulanmış kaynak ve onaylı replay'in
    /// ortak yolu). Yapısal provenance doğrulaması repo içinde tekrarlanır.
    async fn apply_intent(
        &self,
        intent: &SemanticIntent,
        meta: &NewProvenance,
        grant: &WriteGrant,
    ) -> MemResult<SemanticWriteOutcome> {
        validate_provenance(&meta.provenance)?;
        let semantic = self.semantic();
        let outcome = match intent {
            SemanticIntent::Entity { kind, name } => {
                let entity = semantic
                    .put_entity(
                        &NewEntity::new(kind.clone(), name.clone(), meta.clone()),
                        grant,
                    )
                    .await?;
                SemanticWriteOutcome::Entity(entity.id)
            }
            SemanticIntent::Fact {
                entity_kind,
                entity_name,
                content,
            } => {
                // Oluğun varlığı resolve-or-create ile garanti edilir.
                let entity = semantic
                    .put_entity(
                        &NewEntity::new(entity_kind.clone(), entity_name.clone(), meta.clone()),
                        grant,
                    )
                    .await?;
                let fact = semantic
                    .put_fact(
                        &NewFact::new(entity.id, content.clone(), meta.clone()),
                        grant,
                    )
                    .await?;
                SemanticWriteOutcome::Fact(fact.id)
            }
            SemanticIntent::Triple {
                subject_kind,
                subject_name,
                predicate,
                object_kind,
                object_name,
            } => {
                let relation = semantic
                    .put_relation(
                        &NewRelation {
                            subject: (subject_kind.clone(), subject_name.clone()),
                            predicate: predicate.clone(),
                            object: (object_kind.clone(), object_name.clone()),
                            meta: meta.clone(),
                        },
                        grant,
                    )
                    .await?;
                SemanticWriteOutcome::Relation(relation.id)
            }
        };
        Ok(outcome)
    }

    // -- Retrieval -----------------------------------------------------------

    /// Hibrit retrieval: keyword (FTS5) + recency + importance ağırlıklı
    /// füzyonu; L2 episodik kayıtlar ve L3 oluğları tek havuzda sıralanır.
    ///
    /// Erişilen kayıtlar `touch`'lanır (pekiştirme girdisi). Gerçek saat
    /// yerine deterministik test için [`Self::retrieve_at`] kullanın.
    ///
    /// # Errors
    /// [`MemoryError::Sqlite`], [`MemoryError::Decode`].
    pub async fn retrieve(&self, query: &str, limit: usize) -> MemResult<Vec<ScoredMemory>> {
        self.retrieve_at(query, limit, unix_millis()).await
    }

    /// [`Self::retrieve`]'ün damga-parametreli (deterministik) karşılığı.
    ///
    /// # Errors
    /// [`MemoryError::Sqlite`], [`MemoryError::Decode`].
    pub async fn retrieve_at(
        &self,
        query: &str,
        limit: usize,
        now: i64,
    ) -> MemResult<Vec<ScoredMemory>> {
        let episodes = self.episodes();
        let semantic = self.semantic();
        let keyword_pool = self.config.keyword_pool.max(limit);
        let recency_pool = self.config.recency_pool.max(limit);

        // 1) Keyword kanalı: FTS5 eşleşmeleri (bm25 sırasıyla).
        let episode_hits: Vec<KeywordHit> = episodes.keyword_search(query, keyword_pool).await?;
        let fact_hits = semantic.keyword_search(query, keyword_pool).await?;

        // 2) Recency kanalı: en yeni episode + fact adayları.
        let recent_episodes = episodes.recent(recency_pool).await?;
        let recent_facts = semantic
            .facts_by_status(MemoryStatus::Active, recency_pool)
            .await?;

        // 3) Aday havuzu: iki kanalın birleşimi (kimlik bazlı dedupe).
        let mut pool = CandidatePool::default();
        for hit in &episode_hits {
            pool.mark_keyword_episode(&hit.record_id);
        }
        for hit in &fact_hits {
            pool.mark_keyword_fact(hit.fact_id);
        }
        for episode in &recent_episodes {
            if episode.status != MemoryStatus::Retired {
                pool.push_episode(
                    episode.id,
                    &episode.content,
                    episode.importance,
                    episode.lifecycle.created_at,
                    episode.lifecycle.access_count,
                    episode.provenance.confidence.tier,
                    episode.provenance.source.to_string(),
                );
            }
        }
        for fact in &recent_facts {
            pool.push_fact(
                fact.id,
                &fact.content,
                fact.importance,
                fact.lifecycle.created_at,
                fact.lifecycle.access_count,
                fact.provenance.confidence.tier,
                fact.provenance.source.to_string(),
            );
        }

        // Keyword eşleşmelerinin tam kayıtları yüklenir (recency havuzunda
        // gelmemiş olabilirler); emekli kayıtlar havuza alınmaz.
        for hit in &episode_hits {
            if !pool.contains_episode(&hit.record_id)
                && let Some(episode) = episodes.get(&hit.record_id).await?
                && episode.status != MemoryStatus::Retired
            {
                pool.push_episode(
                    episode.id,
                    &episode.content,
                    episode.importance,
                    episode.lifecycle.created_at,
                    episode.lifecycle.access_count,
                    episode.provenance.confidence.tier,
                    episode.provenance.source.to_string(),
                );
            }
        }
        for hit in &fact_hits {
            if !pool.contains_fact(hit.fact_id)
                && let Some(fact) = semantic.fact(&hit.fact_id).await?
                && fact.status != MemoryStatus::Retired
            {
                pool.push_fact(
                    fact.id,
                    &fact.content,
                    fact.importance,
                    fact.lifecycle.created_at,
                    fact.lifecycle.access_count,
                    fact.provenance.confidence.tier,
                    fact.provenance.source.to_string(),
                );
            }
        }

        // 4) Füzyon + deterministik sıralama + kırpma.
        let candidates = pool.build(self.config.recency_half_life_days, now, &self.config.decay);
        let ranked = crate::retrieval::rank_candidates(candidates, &self.config.weights);
        let top: Vec<(Candidate, f64)> = ranked.into_iter().take(limit).collect();

        // 5) Erişim pekiştirmesi: seçilen kayıtlar touch'lanır.
        for (candidate, _) in &top {
            let id = uuid::Uuid::parse_str(&candidate.id)
                .map_err(|err| MemoryError::Decode(err.to_string()))?;
            if pool.is_fact(&candidate.id) {
                semantic.touch_fact(&FactId::from(id), now).await?;
            } else {
                episodes.touch(&MemoryId::from(id), now).await?;
            }
        }

        // 6) Adayları tanımlı sonuçlara çevir.
        Ok(pool.describe(top))
    }

    // -- Decay ---------------------------------------------------------------

    /// Periyodik bakım geçişi (deterministik):
    /// * TTL'i dolmuş `Candidate` kayıtlar `Archived`'e çekilir
    ///   ([`CANDIDATE_TTL_DAYS`]; docs/06 §9.1 (c)).
    /// * Süresi dolmuş (`expires_at <= now`) `Active` kayıtlar arşivlenir.
    ///
    /// Silme asla yapılmaz — arşivleme var (docs/06 §4.1).
    ///
    /// # Errors
    /// [`MemoryError::Sqlite`], [`MemoryError::Decode`].
    pub async fn decay_pass(&self, now: i64) -> MemResult<DecayReport> {
        let mut report = DecayReport::default();
        let unbounded = usize::MAX;

        // 1) Süresi dolmuş Active episode'lar → Archived.
        for episode in self
            .episodes()
            .list_by_status(MemoryStatus::Active, unbounded)
            .await?
        {
            if let Some(expires_at) = episode.lifecycle.expires_at
                && expires_at <= now
            {
                self.episodes()
                    .set_status(&episode.id, MemoryStatus::Archived, now)
                    .await?;
                report.expired += 1;
            }
        }

        // 2) TTL'i dolmuş adaylar (episode + fact) → Archived.
        let stale_episodes: Vec<MemoryId> = self
            .episodes()
            .list_by_status(MemoryStatus::Candidate, unbounded)
            .await?
            .into_iter()
            .filter(|episode| age_days(now, episode.lifecycle.created_at) >= CANDIDATE_TTL_DAYS)
            .map(|episode| episode.id)
            .collect();
        for id in &stale_episodes {
            self.episodes()
                .set_status(id, MemoryStatus::Archived, now)
                .await?;
            report.stale_candidates += 1;
        }

        let stale_facts: Vec<FactId> = self
            .semantic()
            .facts_by_status(MemoryStatus::Candidate, unbounded)
            .await?
            .into_iter()
            .filter(|fact| age_days(now, fact.lifecycle.created_at) >= CANDIDATE_TTL_DAYS)
            .map(|fact| fact.id)
            .collect();
        for fact_id in &stale_facts {
            self.semantic()
                .set_fact_status(fact_id, MemoryStatus::Archived, now)
                .await?;
            report.stale_candidates += 1;
        }

        if report.total() > 0 {
            tracing::debug!(
                expired = report.expired,
                stale_candidates = report.stale_candidates,
                "decay pass tamamlandı"
            );
        }
        Ok(report)
    }

    /// [`Self::decay_pass`]'ın gerçek saatli karşılığı (periyodik task çağrısı).
    ///
    /// # Errors
    /// [`MemoryError::Sqlite`], [`MemoryError::Decode`].
    pub async fn decay_pass_now(&self) -> MemResult<DecayReport> {
        self.decay_pass(unix_millis()).await
    }

    /// Periyodik decay task'ı kurar: her `interval`'de bir bakım geçişi
    /// çalışır; hata loglanıp geçilir — bakım asla turn'i bloklamaz
    /// (base-hermes "stuck-call" dersi). İade edilen `JoinHandle` abort
    /// edilebilir.
    #[must_use]
    pub fn spawn_decay_task(self: &Arc<Self>, interval: Duration) -> tokio::task::JoinHandle<()> {
        let engine = Arc::clone(self);
        tokio::spawn(async move {
            let mut ticker = tokio::time::interval(interval);
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                ticker.tick().await;
                match engine.decay_pass_now().await {
                    Ok(report) if report.total() > 0 => {
                        tracing::debug!(total = report.total(), "periyodik decay geçişi");
                    }
                    Ok(_) => {}
                    Err(err) => tracing::warn!(error = %err, "decay geçişi başarısız"),
                }
            }
        })
    }

    /// Decay duyarlı etkin önem (retrieval/fusion dışı kullanım ve test).
    #[must_use]
    pub fn effective_importance(
        &self,
        importance: f64,
        created_at: i64,
        access_count: u64,
        now: i64,
    ) -> f64 {
        decay::effective_importance(
            importance,
            age_days(now, created_at),
            access_count,
            &self.config.decay,
        )
    }
}

/// Niyet şekil doğrulaması: boş ad/içerik/predicate erken reddedilir.
fn ensure_intent_shape(intent: &SemanticIntent) -> MemResult<()> {
    let invalid = |what: &str| MemoryError::InvalidInput(what.to_owned());
    match intent {
        SemanticIntent::Entity { kind, name } => {
            if kind.trim().is_empty() {
                return Err(invalid("entity türü boş olamaz"));
            }
            if name.trim().is_empty() {
                return Err(invalid("entity adı boş olamaz"));
            }
        }
        SemanticIntent::Fact {
            entity_name,
            content,
            ..
        } => {
            if entity_name.trim().is_empty() {
                return Err(invalid("oluğun varlık adı boş olamaz"));
            }
            if content.trim().is_empty() {
                return Err(invalid("oluğ metni boş olamaz"));
            }
        }
        SemanticIntent::Triple {
            subject_name,
            predicate,
            object_name,
            ..
        } => {
            if subject_name.trim().is_empty()
                || object_name.trim().is_empty()
                || predicate.trim().is_empty()
            {
                return Err(invalid("triple alanları boş olamaz"));
            }
        }
    }
    Ok(())
}

/// Retrieval aday havuzu: kimlik-bazlı dedupe + kanal işaretleri.
#[derive(Debug, Default)]
struct CandidatePool {
    episodes: HashMap<String, EpisodeDraft>,
    facts: HashMap<String, FactDraft>,
    keyword_episodes: HashSet<String>,
    keyword_facts: HashSet<String>,
}

#[derive(Debug, Clone)]
struct EpisodeDraft {
    content: String,
    created_at: i64,
    access_count: u64,
    importance: f64,
    tier: ConfidenceTier,
    provenance: String,
}

#[derive(Debug, Clone)]
struct FactDraft {
    content: String,
    created_at: i64,
    access_count: u64,
    importance: f64,
    tier: ConfidenceTier,
    provenance: String,
}

impl CandidatePool {
    fn mark_keyword_episode(&mut self, id: &MemoryId) {
        self.keyword_episodes.insert(id.to_string());
    }

    fn mark_keyword_fact(&mut self, id: FactId) {
        self.keyword_facts.insert(id.to_string());
    }

    fn contains_episode(&self, id: &MemoryId) -> bool {
        self.episodes.contains_key(&id.to_string())
    }

    fn contains_fact(&self, id: FactId) -> bool {
        self.facts.contains_key(&id.to_string())
    }

    fn is_fact(&self, key: &str) -> bool {
        self.facts.contains_key(key)
    }

    #[allow(clippy::too_many_arguments)]
    fn push_episode(
        &mut self,
        id: MemoryId,
        content: &str,
        importance: f64,
        created_at: i64,
        access_count: u64,
        tier: ConfidenceTier,
        provenance: String,
    ) {
        self.episodes.insert(
            id.to_string(),
            EpisodeDraft {
                content: content.to_owned(),
                created_at,
                access_count,
                importance,
                tier,
                provenance,
            },
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn push_fact(
        &mut self,
        id: FactId,
        content: &str,
        importance: f64,
        created_at: i64,
        access_count: u64,
        tier: ConfidenceTier,
        provenance: String,
    ) {
        self.facts.insert(
            id.to_string(),
            FactDraft {
                content: content.to_owned(),
                created_at,
                access_count,
                importance,
                tier,
                provenance,
            },
        );
    }

    /// Havuzu füzyon adaylarına çevirir: keyword kanalı kimlik setlerinden,
    /// recency/importance kanalları kayıt alanlarından hesaplanır.
    fn build(&self, recency_half_life: f64, now: i64, decay: &DecayConfig) -> Vec<Candidate> {
        let mut candidates: Vec<(String, bool, Candidate)> =
            Vec::with_capacity(self.episodes.len() + self.facts.len());
        for (key, draft) in &self.episodes {
            let age = age_days(now, draft.created_at);
            candidates.push((
                key.clone(),
                false,
                Candidate::new(
                    key.clone(),
                    f64::from(u8::from(self.keyword_episodes.contains(key))),
                    crate::retrieval::recency_score(age, recency_half_life),
                    decay::effective_importance(draft.importance, age, draft.access_count, decay),
                ),
            ));
        }
        for (key, draft) in &self.facts {
            let age = age_days(now, draft.created_at);
            candidates.push((
                key.clone(),
                true,
                Candidate::new(
                    key.clone(),
                    f64::from(u8::from(self.keyword_facts.contains(key))),
                    crate::retrieval::recency_score(age, recency_half_life),
                    decay::effective_importance(draft.importance, age, draft.access_count, decay),
                ),
            ));
        }

        // Deterministik girdi sırası (füzyon zaten sıralar; tie-break id'dir).
        candidates.sort_by(|a, b| a.0.cmp(&b.0));
        candidates
            .into_iter()
            .map(|(_, _, candidate)| candidate)
            .collect()
    }

    /// Sıralanmış adayları [`ScoredMemory`] listesine çevirir.
    fn describe(&self, top: Vec<(Candidate, f64)>) -> Vec<ScoredMemory> {
        top.into_iter()
            .filter_map(|(candidate, score)| {
                if self.is_fact(&candidate.id) {
                    let draft = self.facts.get(&candidate.id)?;
                    Some(ScoredMemory {
                        kind: MemoryKind::Fact,
                        id: candidate.id.clone(),
                        content: draft.content.clone(),
                        score,
                        effective_importance: candidate.importance,
                        unverified: !draft.tier.is_verified_like(),
                        provenance_summary: draft.provenance.clone(),
                    })
                } else {
                    let draft = self.episodes.get(&candidate.id)?;
                    Some(ScoredMemory {
                        kind: MemoryKind::Episode,
                        id: candidate.id.clone(),
                        content: draft.content.clone(),
                        score,
                        effective_importance: candidate.importance,
                        unverified: !draft.tier.is_verified_like(),
                        provenance_summary: draft.provenance.clone(),
                    })
                }
            })
            .collect()
    }
}
