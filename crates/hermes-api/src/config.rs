//! API server yapılandırması: backend hedefi ve auth token env eşlemeleri.
//!
//! Env değişkenleri (hepsi opsiyonel):
//!
//! | Değişken | Anlam | Varsayılan |
//! | --- | --- | --- |
//! | `HERMES_API_TOKEN` | İstemcilerin taşıması gereken Bearer token | yok → **dev modu** (kimlik doğrulama kapalı) |
//! | `HERMES_PROVIDER_BASE_URL` | Upstream OpenAI-uyumlu API kökü | `https://api.openai.com/v1` |
//! | `HERMES_PROVIDER_API_KEY` | Upstream'e gönderilecek anahtar (yoksa `OPENAI_API_KEY` denenir; ikisi de yoksa Authorization yazılmaz) | yok |
//! | `HERMES_PROVIDER_MODELS` | `/v1/models` kataloğu (virgülle ayrık) | boş → katalog yok, model adı pas geçilir |
//!
//! GÜVENLİK NOTU: `HERMES_API_TOKEN` tanımlı değilken sunucu **açık erişimle**
//! çalışır. Bu bilinçli bir dev modudur; prodüksiyonda token mutlaka set
//! edilmelidir. Token karşılaştırması v0'da basit eşitliktir; sabit-zamanlı
//! karşılaştırma (constant-time) güvenlik turunda eklenecektir.

/// Upstream model sağlayıcı hedefi: OpenAI-uyumlu compatible transport'un
/// parametreleri. Kurulum sırasında ağ bağlantısı açılmaz; bağlantı yalnız
/// ilk istek anında kurulur (testler harici ağa çıkmaz).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderBackendConfig {
    /// Upstream API kökü (sonda `/` olmadan), örn. `https://api.openai.com/v1`.
    pub base_url: String,
    /// Upstream'e gönderilecek API anahtarı; `None` ise Authorization hiç
    /// yazılmaz (yerel uçlar: Ollama/LM Studio).
    pub api_key: Option<String>,
    /// `GET /v1/models` kataloğu; boşsa model adı backend'e pas geçilir.
    pub models: Vec<String>,
}

/// Sunucunun çalışma-zamanı yapılandırması.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerConfig {
    /// Auth token: `Some` → Bearer zorunlu; `None` → dev modu (açık erişim).
    pub api_token: Option<String>,
    /// Upstream model sağlayıcı hedefi.
    pub provider: ProviderBackendConfig,
}

impl ServerConfig {
    /// Auth zorunlu modda yapılandırma kurar.
    #[must_use]
    pub fn secured(api_token: impl Into<String>, provider: ProviderBackendConfig) -> Self {
        Self {
            api_token: Some(api_token.into()),
            provider,
        }
    }

    /// Dev modu yapılandırması (kimlik doğrulama kapalı).
    #[must_use]
    pub fn open(provider: ProviderBackendConfig) -> Self {
        Self {
            api_token: None,
            provider,
        }
    }

    /// Env'den yapılandırma okur (yukarıdaki tablo). Sunucu kurulumunda
    /// kullanılır; testler belirli (deterministik) config kurar.
    #[must_use]
    pub fn from_env() -> Self {
        let api_token = std::env::var("HERMES_API_TOKEN")
            .ok()
            .map(|token| token.trim().to_string())
            .filter(|token| !token.is_empty());
        let base_url = std::env::var("HERMES_PROVIDER_BASE_URL")
            .ok()
            .filter(|url| !url.trim().is_empty())
            .unwrap_or_else(|| "https://api.openai.com/v1".to_string());
        let api_key = std::env::var("HERMES_PROVIDER_API_KEY")
            .ok()
            .filter(|key| !key.trim().is_empty())
            .or_else(|| {
                std::env::var("OPENAI_API_KEY")
                    .ok()
                    .filter(|key| !key.trim().is_empty())
            });
        let models = std::env::var("HERMES_PROVIDER_MODELS")
            .ok()
            .map(|list| {
                list.split(',')
                    .map(str::trim)
                    .filter(|model| !model.is_empty())
                    .map(str::to_string)
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        Self {
            api_token,
            provider: ProviderBackendConfig {
                base_url,
                api_key,
                models,
            },
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    #[test]
    fn open_and_secured_modes_differ_by_token() {
        let provider = ProviderBackendConfig {
            base_url: "http://localhost/v1".to_string(),
            api_key: None,
            models: Vec::new(),
        };
        let open = ServerConfig::open(provider.clone());
        assert!(open.api_token.is_none());
        let secured = ServerConfig::secured("t0ken", provider);
        assert_eq!(secured.api_token.as_deref(), Some("t0ken"));
    }

    #[test]
    fn model_list_parsing_splits_trimmed_commas() {
        let raw = " a , b ,, c ";
        let models: Vec<String> = raw
            .split(',')
            .map(str::trim)
            .filter(|model| !model.is_empty())
            .map(str::to_string)
            .collect();
        assert_eq!(models, vec!["a", "b", "c"]);
    }
}
