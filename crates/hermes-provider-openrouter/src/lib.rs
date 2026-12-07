//! OpenRouter aggregator adaptörü (200+ model, tek endpoint).
//!
//! OpenRouter, OpenAI-uyumlu `/chat/completions` wire'ını konuşur (docs/04
//! §1.1 #4): bu crate bu yüzden `hermes-provider-compatible` transport'unun
//! **ince bir profil parametrelendirmesidir** — ortak HTTP+SSE davranışı,
//! hata taksonomisi ve akış normalizasyonu tek çekirdekte yaşar.
//!
//! Profil özellikleri:
//!
//! - `base_url`: `https://openrouter.ai/api/v1` (base-hermes paritesi).
//! - API anahtarı `OPENROUTER_API_KEY` env değişkeninden okunur (§8:
//!   secret asla koda gömülmez; transport her çağrıda env'e bakar — dolaylı
//!   rotate desteği).
//! - Varsayılan model, base-hermes `fallback_models` başına paritelidir:
//!   `anthropic/claude-sonnet-4.6`.
//!
//! OpenRouter'a özgü zenginlikler (sticky routing için `session_id` header'ı,
//! `provider.only` endpoint pin'leri, katalog klevanları) Phase 2'de quirk
//! katmanı olarak aynı transport üzerine eklenir.

use hermes_provider_compatible::{CompatibleTransport, ProviderProfile};

/// OpenRouter profili: endpoint, varsayılan model, auth env adı ve yetenek
/// beyanı (genel OpenAI-uyumlu varsayılan seti).
pub const OPENROUTER_PROFILE: ProviderProfile = ProviderProfile::custom(
    "openrouter",
    "https://openrouter.ai/api/v1",
    "anthropic/claude-sonnet-4.6",
    "OPENROUTER_API_KEY",
);

/// Varsayılan OpenRouter transport'u; `OPENROUTER_API_KEY` env değişkenini
/// kullanır.
#[must_use]
pub fn transport() -> CompatibleTransport {
    CompatibleTransport::new(&OPENROUTER_PROFILE)
}

#[cfg(test)]
mod tests {
    // id() trait metodu; testlerde kapsam gerektirir.
    use hermes_provider_compatible::ModelProvider;

    use super::*;

    #[test]
    fn profile_fields_match_contract() {
        assert_eq!(OPENROUTER_PROFILE.name, "openrouter");
        assert_eq!(OPENROUTER_PROFILE.base_url, "https://openrouter.ai/api/v1");
        assert_eq!(
            OPENROUTER_PROFILE.default_model,
            "anthropic/claude-sonnet-4.6"
        );
        assert_eq!(OPENROUTER_PROFILE.api_key_env, "OPENROUTER_API_KEY");
    }

    #[test]
    fn profile_inherits_openai_compatible_capabilities() {
        assert_eq!(
            OPENROUTER_PROFILE.capabilities,
            hermes_provider_compatible::profile::OPENAI_COMPATIBLE_CAPABILITIES
        );
    }

    #[test]
    fn transport_follows_profile() {
        let transport = transport();
        assert_eq!(transport.id(), "openrouter");
        assert_eq!(transport.base_url(), "https://openrouter.ai/api/v1");
        assert_eq!(transport.api_key_env(), "OPENROUTER_API_KEY");
    }

    #[test]
    fn cloud_endpoint_is_https_without_trailing_slash() {
        // Bulut uç sözleşmesi: TLS zorunlu, sonda fazladan '/' olmadan
        // (CompatibleTransport base_url'i trim eder; profil zaten temizdir).
        let url = OPENROUTER_PROFILE.base_url;
        assert!(url.starts_with("https://openrouter.ai"));
        assert!(url.ends_with("/api/v1"));
        assert!(!url.ends_with('/'));
    }

    #[test]
    fn transport_reports_profile_capabilities() {
        // Trait yüzeyi (ModelProvider::capabilities) profil beyanıyla
        // birebir dönmelidir: capability seçimi transport'tan sızamaz.
        assert_eq!(transport().capabilities(), OPENROUTER_PROFILE.capabilities);
    }

    #[test]
    fn wire_body_carries_profile_default_model() {
        // Model eşleme: kullanıcı model pin'lemediğinde tele yazılacak
        // model profilin default'udur (base-hermes fallback_models paritesi).
        let request = hermes_provider_compatible::CompletionRequest::new(
            OPENROUTER_PROFILE.default_model,
            vec![hermes_provider_compatible::Message::user("merhaba")],
        );
        let body = hermes_provider_compatible::wire::build_request_body(&request, false);
        assert_eq!(body["model"], "anthropic/claude-sonnet-4.6");
        assert_eq!(body["stream"], false);
    }

    #[test]
    fn wire_stream_mode_requests_usage_in_final_chunk() {
        // Wire alanları: stream=true iken usage toplama için
        // stream_options.include_usage zorunlu (§6 madde 4); non-stream
        // gövdede alan hiç yazılmaz.
        let request = hermes_provider_compatible::CompletionRequest::new(
            OPENROUTER_PROFILE.default_model,
            vec![hermes_provider_compatible::Message::user("akışla")],
        );
        let streaming = hermes_provider_compatible::wire::build_request_body(&request, true);
        assert_eq!(streaming["stream"], true);
        assert_eq!(streaming["stream_options"]["include_usage"], true);

        let plain = hermes_provider_compatible::wire::build_request_body(&request, false);
        assert!(plain["stream_options"].is_null());
    }
}
