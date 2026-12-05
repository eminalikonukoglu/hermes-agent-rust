//! # hermes-provider-anthropic
//!
//! Anthropic Messages API adaptörü (docs/04-provider-engine.md §1.1 #2).
//!
//! Anthropic wire'ı OpenAI wire'ından **farklıdır**: `system` ayrı üst-alan,
//! içerik bloklar dizide (`text`/`tool_use`/`tool_result`), auth `x-api-key`
//! ve `anthropic-version` başlıklarıyla, SSE olayları isimlidir
//! (`message_start` / `content_block_delta(text_delta|input_json_delta)` /
//! `message_stop`). Bu crate bu yüzden kendi request/response map'lemesini
//! yazar; fakat **generic HTTP+SSE katmanını `hermes-provider-compatible`'tan
//! yeniden kullanır**:
//!
//! - [`hermes_provider_compatible::sse::SseDecoder`] — çerçeve çözücü
//! - [`hermes_provider_compatible::error::ProviderError`] — hata taksonomisi
//! - [`hermes_provider_compatible::redact::SimpleSecretRedactor`] — secret
//!   maskeleme (§8)
//! - [`hermes_provider_compatible::profile::ProviderProfile`] — declaratif
//!   profil tipi (crate'ler arası tek profil sözleşmesi)
//!
//! Modül düzeni:
//!
//! - [`wire`] — canonical tipler ⇄ Messages API JSON (istek inşası, yanıt/
//!   usage/tool_use ayrıştırma).
//! - [`stream`] — Messages SSE akışının normalize edilmiş [`StreamEvent`]
//!   dizisine çevrilmesi.
//! - [`transport`] — [`AnthropicTransport`]: [`ModelProvider`] impl (non-stream
//!   `complete`, pump'lı `stream`).

pub mod stream;
pub mod transport;
pub mod wire;

pub use transport::AnthropicTransport;

use hermes_core::ProviderCapabilities;
use hermes_provider_compatible::profile::ProviderProfile;

/// Anthropic profili: endpoint, varsayılan model, auth env adı ve yetenek
/// beyanı.
///
/// Yetenek notları: tool calling + akışkan tool çağrıları + görsel girdi +
/// prompt caching (cache_control marker'ları Phase 2'de context engine'den
/// gelir) açık; structured output Anthropic'te beta `output_format` alanıyla
/// taşındığı için P0'da kapalıdır; ses girdi desteklenmez.
pub const ANTHROPIC_PROFILE: ProviderProfile = ProviderProfile {
    name: "anthropic",
    base_url: "https://api.anthropic.com",
    default_model: "claude-sonnet-4-6",
    api_key_env: "ANTHROPIC_API_KEY",
    capabilities: ProviderCapabilities {
        tool_calling: true,
        parallel_tool_calls: true,
        streaming_tool_calls: true,
        vision: true,
        audio_input: false,
        structured_output: false,
        prompt_caching: true,
        max_context_tokens: Some(200_000),
    },
};

/// Varsayılan Anthropic transport'u; `ANTHROPIC_API_KEY` env değişkenini
/// kullanır.
#[must_use]
pub fn transport() -> transport::AnthropicTransport {
    transport::AnthropicTransport::new(&ANTHROPIC_PROFILE)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    // id()/capabilities() trait metotlarıdır; testlerde kapsam gerektirir.
    use hermes_core::ModelProvider;

    use super::*;

    #[test]
    fn profile_fields_match_contract() {
        assert_eq!(ANTHROPIC_PROFILE.name, "anthropic");
        assert_eq!(ANTHROPIC_PROFILE.base_url, "https://api.anthropic.com");
        assert_eq!(ANTHROPIC_PROFILE.default_model, "claude-sonnet-4-6");
        assert_eq!(ANTHROPIC_PROFILE.api_key_env, "ANTHROPIC_API_KEY");
    }

    #[test]
    fn profile_capability_bits_reflect_wire_reality() {
        // Profil sabittir: beyanlar const blokta derleme zamanı garantisi olur.
        const {
            assert!(ANTHROPIC_PROFILE.capabilities.tool_calling);
            assert!(ANTHROPIC_PROFILE.capabilities.streaming_tool_calls);
            assert!(ANTHROPIC_PROFILE.capabilities.vision);
            assert!(ANTHROPIC_PROFILE.capabilities.prompt_caching);
            // structured_output P0'da kapalı (beta output_format alanı).
            assert!(!ANTHROPIC_PROFILE.capabilities.structured_output);
            assert!(!ANTHROPIC_PROFILE.capabilities.audio_input);
            assert!(matches!(
                ANTHROPIC_PROFILE.capabilities.max_context_tokens,
                Some(200_000)
            ));
        };
    }

    #[test]
    fn transport_follows_profile() {
        let t = transport();
        assert_eq!(t.id(), "anthropic");
        assert_eq!(t.base_url(), "https://api.anthropic.com");
        assert_eq!(t.api_key_env(), "ANTHROPIC_API_KEY");
    }
}
