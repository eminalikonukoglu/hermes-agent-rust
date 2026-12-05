//! [`ModelGateway`] portunun gerçek gerçeklemesi: çekirdek
//! [`hermes_core::ModelProvider`] sözleşmesini agent portuna sarmalar.
//!
//! Kurulum seçenekleri:
//! - [`RuntimeModelGateway::mock`] — offline demolar/testler
//!   ([`MockModelProvider`]).
//! - [`RuntimeModelGateway::compatible`] — `hermes-provider-compatible`
//!   transport'uyla OpenAI-uyumlu uç (base_url + opsiyonel API anahtarı).
//! - [`RuntimeModelGateway::from_provider`] — dışarıdan enjekte edilmiş
//!   provider (test kompozisyonu).

use std::sync::Arc;

use async_trait::async_trait;
use hermes_agent::ModelGateway;
use hermes_core::{CompletionRequest, CompletionResponse, EventStream, ModelProvider};
use hermes_provider_compatible::{CompatibleTransport, ProviderProfile};

use crate::mock::MockModelProvider;

/// Agent portunu çekirdek provider sözleşmesine bağlayan ince sarmalayıcı.
///
/// Fallback/kimlik yönetimi arkadaki provider'a (router katmanı) aittir; bu
/// tip yalnızca ownership (`Arc<dyn ModelProvider>`) ve imza çevirisini taşır.
#[derive(Clone)]
pub struct RuntimeModelGateway {
    provider: Arc<dyn ModelProvider>,
}

impl RuntimeModelGateway {
    /// Çekirdek provider sözleşmesini agent portuna bağlar.
    #[must_use]
    pub fn from_provider(provider: Arc<dyn ModelProvider>) -> Self {
        Self { provider }
    }

    /// Offline mock gateway (Gün 7 demosu ve testler).
    #[must_use]
    pub fn mock() -> Self {
        Self::from_provider(Arc::new(MockModelProvider::new()))
    }

    /// OpenAI-uyumlu uçla gerçek transport kurar. `api_key` `None` ise
    /// Authorization başlığı hiç yazılmaz (yerel uçlar: Ollama/LM Studio).
    #[must_use]
    pub fn compatible(
        base_url: impl Into<String>,
        api_key: Option<String>,
        capabilities: hermes_core::ProviderCapabilities,
    ) -> Self {
        let transport = CompatibleTransport::for_endpoint(base_url, api_key, capabilities);
        Self::from_provider(Arc::new(transport))
    }

    /// Statik [`ProviderProfile`] ile transport kurar (örn. OpenAI profili).
    #[must_use]
    pub fn from_profile(profile: &ProviderProfile) -> Self {
        let transport = CompatibleTransport::new(profile);
        Self::from_provider(Arc::new(transport))
    }

    /// Arkadaki provider kimliği (`mock`, `openai`, `openai-compatible`, …).
    #[must_use]
    pub fn provider_id(&self) -> &str {
        self.provider.id()
    }

    /// Arkadaki provider'ın yetenek beyanı.
    #[must_use]
    pub fn capabilities(&self) -> hermes_core::ProviderCapabilities {
        self.provider.capabilities()
    }
}

impl std::fmt::Debug for RuntimeModelGateway {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RuntimeModelGateway")
            .field("provider", &self.provider.id())
            .finish()
    }
}

#[async_trait]
impl ModelGateway for RuntimeModelGateway {
    async fn complete(&self, request: CompletionRequest) -> anyhow::Result<CompletionResponse> {
        self.provider.complete(&request).await
    }

    async fn stream(&self, request: CompletionRequest) -> anyhow::Result<EventStream> {
        self.provider.stream(&request).await
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use hermes_core::{Message, ProviderCapabilities, StopReason};

    fn offline_capabilities() -> ProviderCapabilities {
        ProviderCapabilities {
            tool_calling: true,
            ..ProviderCapabilities::default()
        }
    }

    #[tokio::test]
    async fn mock_gateway_completes_offline() {
        let gateway = RuntimeModelGateway::mock();
        assert_eq!(gateway.provider_id(), "mock");
        let request = CompletionRequest::new("mock", vec![Message::user("merhaba")]);
        let response = gateway.complete(request).await.unwrap();
        assert_eq!(response.content, "MOCK: merhaba");
        assert_eq!(response.stop_reason, StopReason::Stop);
    }

    #[test]
    fn compatible_gateway_reports_transport_identity() {
        let gateway = RuntimeModelGateway::compatible(
            "http://localhost:11434/v1",
            None,
            offline_capabilities(),
        );
        assert_eq!(gateway.provider_id(), "openai-compatible");
        assert!(gateway.capabilities().tool_calling);
    }

    #[test]
    fn profile_gateway_uses_profile_name() {
        let gateway =
            RuntimeModelGateway::from_profile(&hermes_provider_compatible::OPENAI_PROFILE);
        assert_eq!(gateway.provider_id(), "openai");
    }

    #[test]
    fn debug_shows_provider_id_only() {
        let gateway = RuntimeModelGateway::mock();
        let rendered = format!("{gateway:?}");
        assert!(rendered.contains("mock"));
        assert!(!rendered.contains("VecDeque"));
    }
}
