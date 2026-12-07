//! Learning loop iskeleti (docs/08-skills-learning.md §5 pipeline'ının
//! deterministik katmanları; Phase 2–3): görev sonrası outcome değerlendirme,
//! tekrar sinyali tespiti, skill taslağı üretimi, doğrulama, onay kapısı ve
//! sürüm depositini kullanan iyileştirme döngüsü.
//!
//! Pipeline ile modül eşlemesi:
//!
//! - [`outcome`] — TASK COMPLETED çıktısı [`OutcomeRecord`].
//! - [`evaluator`] — OUTCOME EVALUATION + REUSABLE PATTERN DETECTED
//!   ([`OutcomeEvaluator`] trait'i; kural tabanlı varsayılan).
//! - [`draft`] — SKILL DRAFT ([`SkillDraftGenerator`]; frontmatter alanları
//!   `hermes-skills` manifest şemasıyla birebir).
//! - [`review`] — REVIEW FORK sözleşmesi ([`ReviewFork`]: izole girdi, tek
//!   fork kuralı, veto/passes kaydı; [`ReviewAgent`] + deterministik
//!   [`HeuristicReviewer`]).
//! - [`curator`] — ömür döngüsü bakımı ([`Curator`]: active→stale→archived
//!   geçiş matrisi, konsolidasyon planı, deprecated işaretleme; §7.1 yetki
//!   matrisi guard'ları).
//! - [`validation`] — VALIDATION dry-run ([`ValidationStage`]; Pass/Fail raporu).
//! - [`approval`] — USER/POLICY APPROVAL ([`ApprovalGate`]; varsayılan
//!   `RequireApproval`: onaysız taslak registry'ye girmez) + SKILL REGISTRY
//!   yazma çağrısı ([`SkillRegistryWrite`] → `hermes-skills::ContentStore`).
//! - [`improve`] — mevcut skill için patch önerisi ve geri alınabilir sürüm
//!   geçişi ([`ImprovementLoop`]; registry versiyonlaması üzerinden).
//! - [`lifecycle`] — onay/promosyon/rollback API'si ([`SkillLifecycle`];
//!   review + validation + onay kapısını tek kapıda birleştirir, JSONL
//!   denetim izi üretir; CLI bağlantısı entegratördedir).
//!
//! LLM'e dayalı aşamalar (review fork, sınıflandırma) bu crate'te değildir;
//! docs/08 §5 tablosundaki "deterministik" sahiplik burada koda çevrilir.

#![forbid(unsafe_code)]
#![warn(missing_docs)]

pub mod approval;
pub mod curator;
pub mod draft;
pub mod error;
pub mod evaluator;
pub mod improve;
pub mod lifecycle;
pub mod outcome;
pub mod review;
pub mod validation;

pub use approval::{
    ApprovalAction, ApprovalEvent, ApprovalGate, ApprovalPolicy, GateSubmission, InstalledSkill,
    PendingDraft, SkillRegistryWrite,
};
pub use curator::{
    ConsolidationPair, Curator, CuratorAction, CuratorConfig, CuratorDecision, CuratorEvent,
    CuratorRunReport, CuratorSink, CuratorStateStore, LifecycleState, MemoryCuratorState,
    RegistryCuratorSink, SkillOrigin, SkillSnapshot,
};
pub use draft::{SkillDraft, SkillDraftGenerator, SkillTestCase, TestCaseKind};
pub use error::LearnError;
pub use evaluator::{Evaluation, OutcomeEvaluator, ReusableVerdict, RuleBasedEvaluator, Signal};
pub use improve::{ImprovementLoop, PatchProposal};
pub use lifecycle::{
    ApprovalMode, LifecycleAction, LifecycleBuilder, LifecycleEvent, LifecyclePolicy,
    LifecycleRegistry, PromotionOutcome, SkillLifecycle,
};
pub use outcome::{OutcomeRecord, UserFeedback};
pub use review::{
    ForkRecord, ForkStatus, HeuristicReviewer, ReviewAgent, ReviewDecision, ReviewError,
    ReviewFork, ReviewInput, ReviewRecord, ReviewVerdict,
};
pub use validation::{CheckResult, ValidationReport, ValidationStage, Verdict};
