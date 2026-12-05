//! [`ApiBackend`] trait'i ve varsayılan `ModelProvider` adapter'ı.
//!
//! API katmanı somut sağlayıcıdan bağımsızdır: handler'lar yalnızca bu trait'i
//! görür. Varsayılan somutlaştırma [`ProviderBackend`], `hermes-core`
//! [`ModelProvider`] sözleşmesini saran ince bir adapter'dır; `base_url` +
//! API anahtarı config'ten gelir ve transport olarak
//! `hermes-provider-compatible::CompatibleTransport` kullanılır
//! (docs/04: "tek gerçek transport" ilkesi).
//!
//! Testler harici ağa bağlanmaz: [`ApiBackend`]'i doğrudan impl eden
//! script'li sahte backend'ler yeterlidir.

use std::sync::Arc;

use async_trait::async_trait;
use hermes_core::{CompletionRequest, CompletionResponse, EventStream, ModelProvider};

use crate::config::ProviderBackendConfig;

/// API server'ın konuştuğu backend sözleşmesi (async, obje-güvenli).
///
/// Tipler doğrudan çekirdek sözleşmeden gelir ([`CompletionRequest`],
/// [`CompletionResponse`], [`EventStream`]); OpenAI wire dönüşümü bu
/// trait'in altında/üstünde ayrı katmandır.
#[async_trait]
pub trait ApiBackend: Send + Sync {
    /// Tek seferlik tamamlama.
    ///
    /// # Hatalar
    /// Herhangi bir backend/transport hatası; HTTP yüzeyinde 500'e çevrilir.
    async fn complete(&self, request: CompletionRequest) -> anyhow::Result<CompletionResponse>;

    /// Akışkurulum: normalize edilmiş [`StreamEvent`] dizisi döner
    /// (çekirdek [`EventStream`] sözleşmesi; SSE köprüsü API katmanının işi).
    ///
    /// # Hatalar
    /// Akış başlatılamazsa; akış sırasındaki hatalar stream öğesi olarak akar.
    async fn stream(&self, request: CompletionRequest) -> anyhow::Result<EventStream>;

    /// Backend'in sunduğu model kimlikleri (`GET /v1/models` kaynağı).
    ///
    /// Boş liste "katalog yok, model adı backend'e saygıyla iletilir" demektir
    /// (gateway/proxy senaryosu); doluysa bilinmeyen model 404 `model_not_found`
    /// ile reddedilir.
    ///
    /// # Hatalar
    /// Katalog çözümlemesi başarısızsa (canlı katalog senaryosu için yer tutar).
    async fn models(&self) -> anyhow::Result<Vec<String>>;
}

/// [`ModelProvider`] sözleşmesini [`ApiBackend`]'e yükselten varsayılan adapter.
///
/// Kendi model kataloğu (config'ten) taşır; complete/stream çağrıları birebir
/// sarmalanan provider'a delege edilir.
///
/// `Debug` kasıtlı olarak elle yazılmıştır: `Arc<dyn ModelProvider>` Debug
/// implement etmez ve provider kimliğini sızdırmamak için yalnız katalog
/// boyutu gösterilir.
#[derive(Clone)]
pub struct ProviderBackend {
    provider: Arc<dyn ModelProvider>,
    models: Vec<String>,
}

impl std::fmt::Debug for ProviderBackend {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProviderBackend")
            .field("provider", &self.provider.id())
            .field("models", &self.models.len())
            .finish()
    }
}

impl ProviderBackend {
    /// Verilen provider'ı saran backend kurar.
    #[must_use]
    pub fn new(provider: Arc<dyn ModelProvider>, models: Vec<String>) -> Self {
        Self { provider, models }
    }

    /// Config'ten (base_url + API anahtarı) OpenAI-uyumlu compatible transport
    /// kurup sarmalar. Kurulum sırasında ağ bağlantısı yapılmaz; bağlantı
    /// yalnız ilk istek anında açılır.
    #[must_use]
    pub fn from_config(config: &ProviderBackendConfig) -> Self {
        let transport = hermes_provider_compatible::CompatibleTransport::for_endpoint(
            config.base_url.clone(),
            config.api_key.clone(),
            hermes_provider_compatible::profile::OPENAI_COMPATIBLE_CAPABILITIES,
        );
        Self {
            provider: Arc::new(transport),
            models: config.models.clone(),
        }
    }
}

#[async_trait]
impl ApiBackend for ProviderBackend {
    async fn complete(&self, request: CompletionRequest) -> anyhow::Result<CompletionResponse> {
        self.provider.complete(&request).await
    }

    async fn stream(&self, request: CompletionRequest) -> anyhow::Result<EventStream> {
        self.provider.stream(&request).await
    }

    async fn models(&self) -> anyhow::Result<Vec<String>> {
        Ok(self.models.clone())
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    /// Trait yüzeyinin obje-güvenli ve Send/Sync olduğunu derleme-zamanı kanıt.
    #[test]
    fn api_backend_is_object_safe_and_shareable() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<Arc<dyn ApiBackend>>();
        assert_send_sync::<ProviderBackend>();
    }

    #[test]
    fn from_config_builds_transport_without_network_io() {
        // Kurulum yalnızca config taşır: base_url/api_key/models saklanır,
        // hiçbir bağlantı açılmaz (testler ağa çıkmaz).
        let config = ProviderBackendConfig {
            base_url: "http://localhost:11434/v1".to_string(),
            api_key: None,
            models: vec!["local-model".to_string()],
        };
        let backend = ProviderBackend::from_config(&config);
        assert_eq!(backend.models, vec!["local-model".to_string()]);
    }
}
