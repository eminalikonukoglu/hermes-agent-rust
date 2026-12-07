//! Context engine çekirdeği — IO'suz, dar sözleşme yüzeyi (`docs/07-context-engine.md`).
//!
//! Bu crate PLAN §7 "Context Engine"in Phase 1 çekirdeğidir. Ağ/disk IO'su YOKTUR;
//! LLM erişimi [`summarize::SummaryModel`] trait'iyle ters çevrilmiştir (uygulama bu
//! crate'te değildir). Kutsal kural — *"per-conversation prompt caching is sacred"* —
//! buradaki her tipin tasarım kısıtıdır.
//!
//! Modül haritası:
//! - [`estimator`] — CJK-farkında kaba token tahmini (rough-first, bayt/4 kuralı)
//! - [`budget`] — 5 bölge, 200K referans bütçesi, deterministik tahsisçi
//! - [`prefix`] — [`FrozenPrefix`](prefix::FrozenPrefix) + [`PromptCacheKey`](prefix::PromptCacheKey)
//! - [`stability`] — [`StabilityGuard`](stability::StabilityGuard): compression dışı
//!   her mutasyon yasak cache kırılmasıdır
//! - [`plan`] — provider-bağımsız cache marker planı
//! - [`summarize`] — özet modeli sözleşmesi + deterministik [`ExtractiveSummarizer`](summarize::ExtractiveSummarizer)
//! - [`compress`] — bütçe aşımında saf sıkıştırma hattı ([`compress_over_budget`])

pub mod budget;
pub mod compress;
pub mod estimator;
pub mod plan;
pub mod prefix;
pub mod stability;
pub mod summarize;

pub use budget::{BudgetAllocation, ContextError, Region, RegionBudgets, TokenBudget};
pub use compress::{CompressionOutcome, SUMMARY_HEADER, compress_over_budget, tool_results_budget};
pub use estimator::{RoughTokenEstimator, TokenEstimator, estimate_message, estimate_str};
pub use plan::CacheMarkerPlan;
pub use prefix::{FrozenPrefix, PromptCacheKey};
pub use stability::{BumpReason, Mutation, StabilityError, StabilityGuard};
pub use summarize::{ExtractiveSummarizer, SummaryModel};
