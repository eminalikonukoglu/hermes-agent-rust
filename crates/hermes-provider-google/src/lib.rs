//! # hermes-provider-google
//!
//! Google Gemini native API adaptörü (`generateContent` +
//! `streamGenerateContent`, docs/04-provider-engine.md §1.1 #3'ün native P2
//! katmanı).
//!
//! Gemini wire'ı OpenAI wire'ından **farklıdır**: `contents[].parts[]`
//! mesaj modeli, `systemInstruction` ayrı alanı, `functionCall`/
//! `functionResponse` tool karşılıkları, UPPER_SNAKE `finishReason`
//! değerleri ve `data:` satırlarında JSON taşıyan (`event:`'sız)
//! `streamGenerateContent?alt=sse` akışı. Bu crate bu yüzden kendi
//! request/response map'lemesini yazar; fakat **generic HTTP+SSE katmanını
//! `hermes-provider-compatible`'tan yeniden kullanır**:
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
//! - [`wire`] — canonical tipler ⇄ `generateContent` JSON (istek inşası,
//!   yanıt/usage/functionCall ayrıştırma).
//! - [`stream`] — SSE akışının normalize edilmiş [`StreamEvent`] dizisine
//!   çevrilmesi.
//! - [`transport`] — [`GeminiTransport`]: [`ModelProvider`] impl (non-stream
//!   `complete`, pump'lı `stream`).

pub mod stream;
pub mod transport;
pub mod wire;

pub use transport::GeminiTransport;

use hermes_core::ProviderCapabilities;
use hermes_provider_compatible::profile::ProviderProfile;

/// Gemini (AI Studio API key) profili: endpoint, varsayılan model, auth env
/// adı ve yetenek beyanı.
///
/// Yetenek notları: tool calling + akışkan tool çağrıları + görsel girdi +
/// structured output (`responseJsonSchema`) açık; ses girdi muhafazakâr
/// biçimde kapalı (model-bazlı katalog ince ayarı katalogdan gelir).
/// `parallel_tool_calls` Gemini'de istek alanıyla kontrol edilmediği için
/// beyan edilmez (false) — model yine de birden çok functionCall dönebilir.
///
/// Base-hermes paritesi: `env_vars=("GOOGLE_API_KEY", "GEMINI_API_KEY")`
/// düzeni ve `static_models[0]` sessiz varsayılanı (`gemini-3.8-flash`).
/// Varsayılan transport `GEMINI_API_KEY`'i okur; `GOOGLE_API_KEY` alias'ı
/// üst katman config'inde çözülür.
pub const GEMINI_PROFILE: ProviderProfile = ProviderProfile {
    name: "gemini",
    base_url: "https://generativelanguage.googleapis.com/v1beta",
    default_model: "gemini-3.8-flash",
    api_key_env: "GEMINI_API_KEY",
    capabilities: ProviderCapabilities {
        tool_calling: true,
        parallel_tool_calls: false,
        streaming_tool_calls: true,
        vision: true,
        audio_input: false,
        structured_output: true,
        prompt_caching: true,
        max_context_tokens: Some(1_048_576),
    },
};

/// Varsayılan Gemini transport'u; `GEMINI_API_KEY` env değişkenini kullanır.
#[must_use]
pub fn transport() -> transport::GeminiTransport {
    transport::GeminiTransport::new(&GEMINI_PROFILE)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    // id()/capabilities() trait metotlarıdır; testlerde kapsam gerektirir.
    use hermes_core::ModelProvider;

    use super::*;

    #[test]
    fn profile_fields_match_contract() {
        assert_eq!(GEMINI_PROFILE.name, "gemini");
        assert_eq!(
            GEMINI_PROFILE.base_url,
            "https://generativelanguage.googleapis.com/v1beta"
        );
        assert_eq!(GEMINI_PROFILE.default_model, "gemini-3.8-flash");
        assert_eq!(GEMINI_PROFILE.api_key_env, "GEMINI_API_KEY");
    }

    #[test]
    fn profile_capability_bits_reflect_wire_reality() {
        // Profil sabittir: beyanlar const blokta derleme zamanı garantisi olur.
        const {
            assert!(GEMINI_PROFILE.capabilities.tool_calling);
            assert!(GEMINI_PROFILE.capabilities.streaming_tool_calls);
            assert!(GEMINI_PROFILE.capabilities.vision);
            assert!(GEMINI_PROFILE.capabilities.structured_output);
            // Gemini'de paralel tool çağrısı istek alanıyla kontrol edilmez.
            assert!(!GEMINI_PROFILE.capabilities.parallel_tool_calls);
            assert!(!GEMINI_PROFILE.capabilities.audio_input);
        };
    }

    #[test]
    fn transport_follows_profile() {
        let t = transport();
        assert_eq!(t.id(), "gemini");
        assert_eq!(
            t.base_url(),
            "https://generativelanguage.googleapis.com/v1beta"
        );
        assert_eq!(t.api_key_env(), "GEMINI_API_KEY");
    }
}
