//! Statik provider profilleri (docs/04-provider-engine.md §10.1 parity'nin
//! minimal hali): yeni provider = tek `const PROFILE`.
//!
//! P0'da profil yalnızca transport'un ihtiyaç duyduğu declaratif veriyi taşır
//! (kimlik, endpoint, varsayılan model, auth env adı, yetenek beyanı).
//! Pricing/rate-limit/katalog gibi zengin metadata Phase 2'de aynı struct'a
//! eklenir.

use crate::types::ProviderCapabilities;

/// Genel OpenAI-uyumlu uçlar için varsayılan yetenek beyanı: tool calling
/// (+ paralel), akışkan tool çağrıları, görsel girdi, yapılandırılmış çıktı
/// ve otomatik prompt cache. `audio_input` muhafazakâr biçimde kapalıdır —
/// ses girdi desteği model kataloğu geldiğinde model-bazlı açılır.
///
/// `max_context_tokens` model-bazlı ezilir
/// (katalog geldiğinde `ModelInfo.capabilities_patch` kazanır).
pub const OPENAI_COMPATIBLE_CAPABILITIES: ProviderCapabilities = ProviderCapabilities {
    tool_calling: true,
    parallel_tool_calls: true,
    streaming_tool_calls: true,
    vision: true,
    audio_input: false,
    structured_output: true,
    prompt_caching: true,
    max_context_tokens: Some(128_000),
};

/// Declaratif provider profili: tek somut transport (`CompatibleTransport`)
/// bu veriyle parametrelendirilir (docs/04 §2 "tek gerçek transport, diğerleri
/// profil + quirk" gözlemi).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProviderProfile {
    /// Registry kimliği, örn. `"openai"`.
    pub name: &'static str,
    /// API kök adresi, örn. `"https://api.openai.com/v1"` (sonda `/` olmadan).
    pub base_url: &'static str,
    /// Kullanıcı config'te model pin'lemezse kullanılacak model.
    pub default_model: &'static str,
    /// API anahtarının okunacağı env değişkeni (§8 `<PROVIDER>_API_KEY` düzeni).
    pub api_key_env: &'static str,
    /// Statik yetenek beyanı.
    pub capabilities: ProviderCapabilities,
}

/// OpenAI profili — compatible transport'un referans parametrelendirmesi
/// (`hermes-provider-openai` bu sabiti yeniden dışa açar). OpenAI'nin kendisi
/// ses girdisini de destekler; genel uyumlu uç setinden farklılaşan tek bit
/// budur.
pub const OPENAI_PROFILE: ProviderProfile = ProviderProfile {
    name: "openai",
    base_url: "https://api.openai.com/v1",
    default_model: "gpt-4o-mini",
    api_key_env: "OPENAI_API_KEY",
    capabilities: ProviderCapabilities {
        audio_input: true,
        ..OPENAI_COMPATIBLE_CAPABILITIES
    },
};

impl ProviderProfile {
    /// Çalışma-zamanında isimlendirilmiş genel bir OpenAI-uyumlu profil üretir
    /// (xAI, DeepSeek, Groq, Together, Fireworks, Cerebras ve kullanıcı config'inden
    /// gelen özel uçlar). Yetenek seti OpenAI-uyumlu varsayılandan kopyalanır;
    /// provider'ın reddettiği yetenekler profilinde daraltılır.
    #[must_use]
    pub const fn custom(
        name: &'static str,
        base_url: &'static str,
        default_model: &'static str,
        api_key_env: &'static str,
    ) -> Self {
        Self {
            name,
            base_url,
            default_model,
            api_key_env,
            capabilities: OPENAI_COMPATIBLE_CAPABILITIES,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn openai_profile_fields_match_contract() {
        assert_eq!(OPENAI_PROFILE.name, "openai");
        assert_eq!(OPENAI_PROFILE.base_url, "https://api.openai.com/v1");
        assert_eq!(OPENAI_PROFILE.default_model, "gpt-4o-mini");
        assert_eq!(OPENAI_PROFILE.api_key_env, "OPENAI_API_KEY");
        assert_eq!(
            OPENAI_PROFILE.capabilities.max_context_tokens,
            Some(128_000)
        );
        // OpenAI, genel uyumlu setin tüm yeteneklerine ek olarak ses girdisi
        // alır; kalan bitler compatible varsayılanıyla örtüşür.
        assert_ne!(OPENAI_PROFILE.capabilities, OPENAI_COMPATIBLE_CAPABILITIES);
        let mut expected = OPENAI_PROFILE.capabilities;
        expected.audio_input = false;
        assert_eq!(expected, OPENAI_COMPATIBLE_CAPABILITIES);
    }

    #[test]
    fn custom_profile_inherits_openai_compatible_capabilities() {
        let groq = ProviderProfile::custom(
            "groq",
            "https://api.groq.com/openai/v1",
            "llama-3.1-8b-instant",
            "GROQ_API_KEY",
        );
        assert_eq!(groq.capabilities, OPENAI_COMPATIBLE_CAPABILITIES);
    }
}
