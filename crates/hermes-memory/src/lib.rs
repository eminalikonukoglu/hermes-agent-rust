//! Beş katmanlı memory engine (L1-L5): hibrit retrieval, decay, provenance
//! ve onaylı güncelleme.
//!
//! # Katmanlar (PLAN §6, docs/06)
//!
//! * **L1 Working** — [`working::WorkingMemory`]: aktif turn bağlamı; RAM,
//!   ring buffer, diske asla yazılmaz.
//! * **L2 Episodic** — [`episodes`]: SQLite + FTS5 keyword kanalı;
//!   session/turn damgalı olay kayıtları.
//! * **L3 Semantic** — [`semantic`]: entity/fact KV + triple ilişkiler;
//!   yazım **onay kapısından** geçer ([`gate::WriteGrant`] tip-düzeyi
//!   zorunluluk).
//! * L4/L5 Phase 3 kapsamıdır; bu crate bugün yalnız L1-L3 backend'i sunar.
//!
//! # Doğruluk disiplini (PLAN §6'nın "en önemli noktası")
//!
//! * Her kayıt [`provenance::Provenance`] taşır (source/confidence/session/
//!   turn) — alan opsiyonel değildir, kayıtsız yazım derlenemez.
//! * Yanlış-provenance'lı ilk yazım [`provenance::validate_write_provenance`]
//!   ile engellenir (ör. çıkarımın "doğrulanmış" işaretlenmesi).
//! * Doğrulanmamış çıkarım ([`provenance::ConfidenceTier::Inferred`] ve altı)
//!   retrieval çıktısında [`engine::ScoredMemory::unverified`] etiketi taşır.
//! * [`ApprovalPolicy::RequireApproval`] modunda doğrulanmamış semantic
//!   yazım pending kuyruğuna düşer; onaysız yazım gerçekleşmez.
//!
//! # Hibrit retrieval (docs/06 §7 v0 kırpığı)
//!
//! [`retrieval`] modülü deterministik füzyon fonksiyonlarını sunar:
//! keyword (FTS5 `bm25` normalize) + recency (yarı-ömür eğrisi) +
//! importance (decay uygulanmış etkin önem) → ağırlıklı toplam, id
//! tie-break.
//!
//! # Kullanım
//!
//! ```no_run
//! use hermes_memory::{
//!     ApprovalPolicy, MemoryConfig, MemoryEngine, NewProvenance, Provenance,
//!     Confidence, ConfidenceTier, MemorySource, gate::SemanticIntent,
//! };
//!
//! # async fn örnek() -> hermes_memory::MemResult<()> {
//! let engine = MemoryEngine::open_in_memory(MemoryConfig {
//!     approval: ApprovalPolicy::Auto,
//!     ..MemoryConfig::default_profile()
//! })?;
//!
//! // L2: episodik yazım (provenance zorunlu).
//! engine
//!     .record_episode(hermes_memory::NewEpisode::new(
//!         NewProvenance::new(Provenance {
//!             source: MemorySource::UserStated { author: "ali".into() },
//!             confidence: Confidence { tier: ConfidenceTier::Verified, score: 1.0 },
//!             session_id: Some("s1".into()),
//!             turn: Some(1),
//!         }),
//!         "Deploy pipeline yeni sürümü çarşamba günü çalışıyor",
//!     ))
//!     .await?;
//!
//! // Retrieval: keyword + recency + importance füzyonu.
//! let hits = engine.retrieve("deploy pipeline", 5).await?;
//! for hit in &hits {
//!     // Doğrulanmamış çıkarımlar işaretli gelir.
//!     if hit.unverified { /* modele "unverified" etiketiyle göster */ }
//! }
//! # Ok(())
//! # }
//! ```
//!
//! # Windows/GNU notu
//!
//! `rusqlite` `bundled` özellikle derlenir; SQLite amalgamation bu crate ile
//! gelir (crate-local pin, Cargo.toml gerekçesine bakınız).

#![forbid(unsafe_code)]
#![warn(missing_docs)]

pub mod db;
pub mod decay;
pub mod engine;
pub mod episodes;
pub mod error;
pub mod gate;
pub mod ids;
pub mod provenance;
pub mod record;
pub mod retrieval;
pub mod semantic;
pub mod time;
pub mod working;

pub use db::{MemoryDb, SCHEMA_VERSION};
pub use decay::DecayConfig;
pub use engine::{MemoryConfig, MemoryEngine, MemoryKind, ScoredMemory, SemanticWriteOutcome};
pub use episodes::{EpisodeStore, KeywordHit, NewEpisode, SqliteEpisodes};
pub use error::{MemResult, MemoryError};
pub use gate::{
    ApprovalGate, ApprovalPolicy, PendingApproval, SemanticIntent, WriteDecision, WriteGrant,
};
pub use ids::{EntityId, FactId, MemoryId, RelationId};
pub use provenance::{
    Confidence, ConfidenceTier, MemorySource, NewProvenance, Provenance, default_importance,
    initial_status, validate_provenance, validate_write_provenance,
};
pub use record::{Entity, Episode, Fact, Lifecycle, MemoryLayer, MemoryStatus, Relation};
pub use retrieval::{Candidate, RetrievalWeights};
pub use semantic::{FactHit, NewEntity, NewFact, NewRelation, SemanticStore, SqliteSemantic};
pub use working::{WorkingItem, WorkingMemory};
