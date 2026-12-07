//! Yerel Ollama sunucu adaptörü (local-first çıkarım).
//!
//! Ollama, OpenAI-uyumlu `/chat/completions` wire'ını konuşur (docs/04
//! §1.1 #5): bu crate bu yüzden `hermes-provider-compatible` transport'unun
//! **ince bir profil parametrelendirmesidir** — ortak HTTP+SSE davranışı,
//! hata taksonomisi ve akış normalizasyonu tek çekirdekte yaşar (docs/04 §2
//! "tek gerçek transport" gözlemi).
//!
//! Profil özellikleri:
//!
//! - `base_url`: yerel sunucu kökü `http://localhost:11434/v1` (Ollama'nın
//!   OpenAI-uyumlu yüzeyi `/v1` altındadır).
//! - Kimlik doğrulama **yoktur**: `api_key_env` boş dizgedir;
//!   [`CompatibleTransport`] env araması boş adla başarısız olacağı için
//!   `Authorization` başlığı hiç yazılmaz (yerel uç kuralı).
//! - Varsayılan model base-hermes paritesiyle `qwen3.8:27b`'dir
//!   (`test_auxiliary_ollama_local_provider` yerel Ollama hedefi); kullanıcı
//!   config'te model pin'lemezse kullanılır.
//!
//! Yetenek beyanı muhafazakârdır: tool calling + akışkan tool çağrıları
//! açıktır (modern Ollama sürümleri destekler), görsel/ses girdi ve
//! structured output kapalıdır — model katalogu geldiğinde model-bazlı
//! ince ayar (`ModelInfo.capabilities_patch`) bu bitleri açar.

use hermes_provider_compatible::{CompatibleTransport, ProviderProfile};

/// Yerel Ollama profili: endpoint, varsayılan model, auth'suz auth env adı ve
/// muhafazakâr yetenek beyanı.
///
/// Kimlik doğrulamasız uçlarda `api_key_env` **boş dizge** olmalıdır:
/// [`CompatibleTransport`] bu adla env araması yapar, bulamaz ve `Authorization`
/// başlığını hiç yazmaz (boş ad env'te asla bulunamaz — deterministik).
pub const OLLAMA_PROFILE: ProviderProfile = ProviderProfile {
    name: "ollama",
    base_url: "http://localhost:11434/v1",
    default_model: "qwen3.8:27b",
    api_key_env: "",
    capabilities: hermes_provider_compatible::ProviderCapabilities {
        tool_calling: true,
        parallel_tool_calls: true,
        streaming_tool_calls: true,
        vision: false,
        audio_input: false,
        structured_output: false,
        prompt_caching: false,
        max_context_tokens: None,
    },
};

/// Varsayılan Ollama transport'u: [`OLLAMA_PROFILE`] ile kurulu,
/// kimlik doğrulamasız yerel uç.
#[must_use]
pub fn transport() -> CompatibleTransport {
    CompatibleTransport::new(&OLLAMA_PROFILE)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    // id()/capabilities() trait metotlarıdır; testlerde kapsam gerektirir.
    use hermes_provider_compatible::{ModelProvider, ProviderCapabilities};

    use super::*;

    #[test]
    fn profile_fields_match_contract() {
        assert_eq!(OLLAMA_PROFILE.name, "ollama");
        assert_eq!(OLLAMA_PROFILE.base_url, "http://localhost:11434/v1");
        assert_eq!(OLLAMA_PROFILE.default_model, "qwen3.8:27b");
        // Yerel uç: kimlik doğrulama yok → auth env adı boş dizge.
        assert_eq!(OLLAMA_PROFILE.api_key_env, "");
    }

    #[test]
    fn profile_capabilities_are_conservative_local_set() {
        let capabilities: ProviderCapabilities = OLLAMA_PROFILE.capabilities;
        assert!(capabilities.tool_calling);
        assert!(capabilities.streaming_tool_calls);
        assert!(!capabilities.vision);
        assert!(!capabilities.audio_input);
        assert!(!capabilities.structured_output);
        assert!(!capabilities.prompt_caching);
        assert_eq!(capabilities.max_context_tokens, None);
    }

    #[test]
    fn transport_follows_profile() {
        let transport = transport();
        assert_eq!(transport.id(), "ollama");
        assert_eq!(transport.base_url(), "http://localhost:11434/v1");
        assert_eq!(transport.api_key_env(), "");
    }

    #[test]
    fn local_endpoint_is_loopback_http_with_v1_suffix() {
        // Yerel uç sözleşmesi: HTTP (TLS yok), loopback host, Ollama'nın
        // OpenAI-uyumlu /v1 yüzeyi ve sonda fazladan '/' olmadan.
        let url = OLLAMA_PROFILE.base_url;
        assert!(url.starts_with("http://localhost:11434"));
        assert!(url.ends_with("/v1"));
        assert!(!url.ends_with('/'));
        assert!(!url.starts_with("https://"));
    }

    #[test]
    fn transport_reports_profile_capabilities() {
        // Trait yüzeyi (ModelProvider::capabilities) profil beyanıyla
        // birebir dönmelidir: muhafazakâr yerel set transport'tan sızamaz.
        assert_eq!(transport().capabilities(), OLLAMA_PROFILE.capabilities);
    }

    #[test]
    fn wire_body_carries_profile_default_model() {
        // Model eşleme: kullanıcı model pin'lemediğinde tele yazılacak
        // model profilin default'udur (base-hermes paritesi: qwen3.8:27b).
        let request = hermes_provider_compatible::CompletionRequest::new(
            OLLAMA_PROFILE.default_model,
            vec![hermes_provider_compatible::Message::user("merhaba")],
        );
        let body = hermes_provider_compatible::wire::build_request_body(&request, false);
        assert_eq!(body["model"], "qwen3.8:27b");
        assert_eq!(body["stream"], false);
    }

    #[test]
    fn wire_stream_mode_requests_usage_in_final_chunk() {
        // Wire alanları: stream=true iken usage toplama için
        // stream_options.include_usage zorunlu (§6 madde 4); non-stream
        // gövdede alan hiç yazılmaz.
        let request = hermes_provider_compatible::CompletionRequest::new(
            OLLAMA_PROFILE.default_model,
            vec![hermes_provider_compatible::Message::user("akışla")],
        );
        let streaming = hermes_provider_compatible::wire::build_request_body(&request, true);
        assert_eq!(streaming["stream"], true);
        assert_eq!(streaming["stream_options"]["include_usage"], true);

        let plain = hermes_provider_compatible::wire::build_request_body(&request, false);
        assert!(plain["stream_options"].is_null());
    }
}
