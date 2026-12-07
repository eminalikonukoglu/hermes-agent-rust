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

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    // id()/capabilities() trait metotlarıdır; testlerde kapsam gerektirir.
    use hermes_provider_compatible::{
        Message, ModelProvider, ProviderCapabilities, profile::OPENAI_COMPATIBLE_CAPABILITIES, wire,
    };

    use super::*;

    #[test]
    fn profile_is_the_compatible_reference_profile() {
        // Adapter crate'i çekirdekteki referans profili yeniden dışa açar:
        // alanlar tek kaynaktan (profile.rs) gelmelidir.
        assert_eq!(PROFILE, OPENAI_PROFILE);
        assert_eq!(PROFILE.name, "openai");
        assert_eq!(PROFILE.base_url, "https://api.openai.com/v1");
        assert_eq!(PROFILE.default_model, "gpt-4o-mini");
        assert_eq!(PROFILE.api_key_env, "OPENAI_API_KEY");
    }

    #[test]
    fn profile_capabilities_are_general_superset_plus_audio() {
        let capabilities: ProviderCapabilities = PROFILE.capabilities;
        // OpenAI'nin genel uyumlu setten tek farkı ses girdisi; genel bitler
        // aynen korunur (compatible referans testiyle parite).
        assert!(capabilities.audio_input);
        let mut expected = capabilities;
        expected.audio_input = false;
        assert_eq!(expected, OPENAI_COMPATIBLE_CAPABILITIES);
        assert_eq!(capabilities.max_context_tokens, Some(128_000));
    }

    #[test]
    fn transport_follows_profile_identity_and_auth_env() {
        let transport = transport();
        assert_eq!(transport.id(), "openai");
        assert_eq!(transport.base_url(), "https://api.openai.com/v1");
        assert_eq!(transport.api_key_env(), "OPENAI_API_KEY");
    }

    #[test]
    fn transport_reports_profile_capabilities() {
        // Trait yüzeyi (ModelProvider::capabilities) profil beyanıyla birebir
        // dönmelidir: capability seçimi transport'tan sızamaz.
        assert_eq!(transport().capabilities(), PROFILE.capabilities);
    }

    #[test]
    fn wire_body_carries_profile_default_model() {
        // Model eşleme: kullanıcı model pin'lemediğinde tele yazılacak model
        // profilin default'udur; transport bu değeri profile'dan okur.
        let request = hermes_provider_compatible::CompletionRequest::new(
            PROFILE.default_model,
            vec![Message::user("merhaba")],
        );
        let body = wire::build_request_body(&request, false);
        assert_eq!(body["model"], "gpt-4o-mini");
        assert_eq!(body["stream"], false);
        assert!(body["stream_options"].is_null());
    }
}
