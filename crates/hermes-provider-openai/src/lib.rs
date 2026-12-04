//! OpenAI API adaptörü: sohbet tamamlama, streaming ve tool calling.
//!
//! OpenAI Chat Completions wire'ı, `hermes-provider-compatible` transport'unun
//! OpenAI profiliyle konuşulur (docs/04 §2: ortak wire davranışı tek çekirdekte
//! yaşar, adapter crate'ler ince parametrelendirmedir). Responses API ayrı
//! transport olarak Phase 2'de gelir.

use hermes_provider_compatible::{CompatibleTransport, OPENAI_PROFILE, ProviderProfile};

/// OpenAI profili (endpoint, varsayılan model, auth env adı, yetenek beyanı).
pub const PROFILE: ProviderProfile = OPENAI_PROFILE;

/// Varsayılan OpenAI transport'u; `OPENAI_API_KEY` env değişkenini kullanır.
#[must_use]
pub fn transport() -> CompatibleTransport {
    CompatibleTransport::new(&OPENAI_PROFILE)
}
