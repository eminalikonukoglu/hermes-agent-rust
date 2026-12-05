//! # hermes-providers
//!
//! Provider kayıt defteri, yönlendirme (routing), fallback zinciri ve sağlık
//! skoru altyapısı (docs/04-provider-engine.md §2, §4, §5'in P0 katmanı).
//!
//! **Bağımlılık saflığı:** bu crate hiçbir somut `hermes-provider-*`
//! crate'ini bilmez; yalnızca [`hermes_core::ModelProvider`] sözleşmesine
//! karşı kodlanır (docs/04 §2 kural 1). Adapter crate'leri bu yüzeyi
//! kullanır; ters bağımlılık yoktur.
//!
//! Modül düzeni:
//!
//! - [`registry`] — ad → provider kayıt defteri (açık kayıt; docs/04 §2
//!   kural 4).
//! - [`failure`] — hata sınıflandırma sözleşmesi ([`FailureClass`],
//!   [`FailureClassifier`]): `auth/rate/timeout/network` ailesi + terminal
//!   karar.
//! - [`fallback`] — sıralı deneme zinciri ([`FallbackChain`]): ilk sağlıklı
//!   hedefin yanıtını getirir.
//! - [`health`] — success/fail/latency EWMA skoru + breaker
//!   ([`HealthTracker`]).
//! - [`router`] — [`RouterConfig`] stratejileri ve [`ProviderRouter`]:
//!   strateji sıralaması + breaker eleme + health kaydı; kendisi
//!   [`ModelProvider`] olarak davranır.

pub mod failure;
pub mod fallback;
pub mod health;
pub mod registry;
pub mod router;

pub use failure::{
    ChainAction, ClassifiedFailure, DefaultFailureClassifier, FailureClass, FailureClassifier,
};
pub use fallback::FallbackChain;
pub use health::{Admission, HealthConfig, HealthTracker};
pub use registry::ProviderRegistry;
pub use router::{ProviderRouter, RouteTarget, RouterConfig, RoutingStrategy};
