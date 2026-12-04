//! Planlayıcı: görev ayrıştırma (task decomposition) ve Plan → [`TaskDAG`]
//! dönüşümü.
//!
//! PLAN §2/§3 "Agent Engine · Planner" maddesinin Phase-2 gerçeklemesi.
//! docs/03-agent-engine.md §6.4'teki `PolicyEngine` (retry/fallback kararları)
//! ayrı bir modül olarak sonradan eklenecektir; bu crate şu anda **plan
//! decomposition hattını** taşır:
//!
//! 1. [`Plan`]/[`PlanStep`]/[`StepKind`] — serde'li plan veri modeli.
//! 2. [`HeuristicPlanner`] — LLM'siz, deterministik ayrıştırma:
//!    numaralı/madde işaretli satırlar adımlara bölünür ("1. … 2. …"),
//!    "sonra"/"ardından" anahtar sözcükleri bağımlılık kurar; liste bulunamazsa
//!    prompt tek adıma düşer.
//! 3. [`plan_to_dag`] — [`Plan`]'i hermes-scheduler'ın [`TaskDAG`] tipine
//!    çevirir (bağımlılık yalnızca tip dönüşümüdür; döngüsel bağımlılık yoktur).
//! 4. [`Planner`] trait'i + [`LlmPlannerAdapter`] — LLM tabanlı planlayıcı için
//!    kanca: istek metnini üreten backend trait'i ([`LlmPlanBackend`]) enjekte
//!    edilir; bu sürümdeki tek impl [`MockPlanBackend`]'dir.
//!
//! Tüm ayrıştırma saf ve deterministiktir: aynı girdi her zaman aynı
//! [`Plan`]'i üretir (tablo/fixture testlerinin temeli).

pub mod adapter;
pub mod error;
pub mod heuristic;
pub mod plan;

pub use adapter::{LlmPlanBackend, LlmPlannerAdapter, MockPlanBackend, Planner};
pub use error::PlannerError;
pub use heuristic::HeuristicPlanner;
pub use plan::{Plan, PlanStep, StepKind, plan_to_dag};
