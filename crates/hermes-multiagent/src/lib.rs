//! # hermes-multiagent — orkestrasyon çekirdeği
//!
//! docs/09-multi-agent.md §4/§12 ve PLAN.md §9'un v0 karşılığı: plan girişini
//! bağımlılık grafiğine çeviren, bağımsız adımları paralel çalıştıran, bütçe/
//! iptal/retry politikalarını uygulayan ve sonuçları toplayan orkestrasyon
//! katmanı.
//!
//! Modüller:
//! - [`spec`]: [`spec::SubagentSpec`], [`spec::PlanDagInput`] — çalıştırma sözleşmesi
//!   ve plan girişi.
//! - [`runner`]: [`runner::AgentRunner`] trait'i + [`runner::StepContext`] —
//!   orkestratörün çalıştırdığı birimin sözleşmesi.
//! - [`mock`]: [`mock::MockAgentRunner`] — offline testler için script'li runner.
//! - [`adapter`]: [`adapter::HermesAgentRunner`] — hermes-agent'ın public turn
//!   API'sini ([`hermes_agent::run_simple_turn`]) çağıran gerçek adaptör.
//! - [`bus`]: [`bus::InterAgentBus`] — agent→orkestratör ilerleme (mpsc) ve
//!   orkestratör→agent iptal (mpsc) kanalları.
//! - [`budget`]: [`budget::BudgetHandle`] — adım token bütçesi kepengi.
//! - [`orchestrator`]: [`orchestrator::Orchestrator`] — DAG sürücü, paralel
//!   delegation (`JoinSet` + `Semaphore`), retry/skip recovery, kontrol kumandası.
//! - [`aggregate`]: [`aggregate::ResultAggregator`] — birleştirme + çelişki
//!   tespiti (`ConflictNote`, çözüm kullanıcıya ertelenir).
//! - [`conflict`]: [`conflict::VersionLedger`]/[`conflict::WriteGuard`] —
//!   eşzamanlı yazma çatışmalarında optimistic locking (docs/09 §8.2, PLAN §9).
//! - [`recovery`]: [`recovery::LeaseGuardian`] — heartbeat gözcüsü; 3 eksik
//!   heartbeat (≈45 s) sonunda kira düşer ve kaynak `ready` kuyruğuna döner
//!   (docs/09 §11, ADR 0007 §4).
//!
//! Kapsam dışı (sonraki aşamalar): swarm store entegrasyonu, checkpoint/
//! reassign v1, LLM-backed decomposition ve replan.
//!
//! Bağımlılık yönü: `hermes-scheduler` (TaskDAG/admission ilkelleri) ve
//! `hermes-agent` (turn loop) kullanılır; hiçbir provider/tool crate'ine
//! doğrudan bağlanılmaz.

#![forbid(unsafe_code)]

pub mod adapter;
pub mod aggregate;
pub mod budget;
pub mod bus;
pub mod conflict;
pub mod mock;
pub mod orchestrator;
pub mod recovery;
pub mod runner;
pub mod spec;

pub use adapter::HermesAgentRunner;
pub use aggregate::{Aggregation, ConflictNote, MergeStrategy, ResultAggregator};
pub use budget::{BudgetExhausted, BudgetHandle};
pub use bus::{InterAgentBus, StepChannel, TaggedEvent};
pub use conflict::{ConflictDetected, VersionLedger, WriteGuard};
pub use mock::{Behavior, CallRecord, MockAgentRunner};
pub use orchestrator::{
    ControlRemote, MAX_ORCHESTRATION_DEPTH, OrchestrationPolicy, OrchestrationReport, Orchestrator,
    OrchestratorError, RunControl, StepReport, StepStatus, SwarmStatus, control_pair,
};
pub use recovery::{
    DEFAULT_HEARTBEAT_INTERVAL, DEFAULT_TOLERATED_MISSES, DroppedOwner, LeaseGuardian,
    ReclaimReport, WatchdogPolicy,
};
pub use runner::{
    AgentRunner, CancelCommand, CancelReason, EarlyStop, ProgressEvent, StepContext, StepError,
    StepOutcome,
};
pub use spec::{PlanDagInput, PlanStepInput, StepId, SubagentSpec};
