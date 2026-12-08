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
use hermes_core::{CompletionRequest, CompletionResponse, EventStream, ModelProvider, ToolSpec};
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

/// Kompozisyon yapıştırıcısı: config'te seçili model adını ve kayıtlı
/// tool şemalarını, istekte **boş kalan** alanlara damgalar.
///
/// Neden burada: `hermes-agent` loop'u Phase-1 notuyla ne model adını ne
/// tool şemalarını taşır (loop.rs `build_request` belgesi) — her ikisi de
/// kompozisyon bilgisi olduğundan doğal yeri runtime katmanıdır. Böylece
/// canlı provider turunda tool çağrısı, loop sözleşmesi değişmeden devreye
/// girer; loop'a `TurnRequest` entegrasyonu gelirse bu sarmalayıcı
/// kaldırılabilir (ADR 0002 ruhunda: port sözleşmesi sabit, kompozisyon
/// uyarlanabilir).
///
/// Damga kuralı (fail-open): istekteki değer doluysa DOKUNULMAZ (üst
/// katman kararı kazanır); `model` `"mock"`/boş damgalanmaz (offline
/// yolu bozmamak için); tool listesi boşsa `tools` yazılmaz.
#[derive(Clone)]
pub struct StampingGateway {
    inner: Arc<dyn ModelGateway>,
    model: Option<String>,
    tool_specs: Arc<Vec<ToolSpec>>,
}

impl StampingGateway {
    /// İç gateway, damgalanacak model adı ve tool şemalarıyla kurar.
    #[must_use]
    pub fn new(
        inner: Arc<dyn ModelGateway>,
        model: Option<String>,
        tool_specs: Vec<ToolSpec>,
    ) -> Self {
        let model = model
            .map(|model| model.trim().to_owned())
            .filter(|model| !model.is_empty() && model != "mock");
        Self {
            inner,
            model,
            tool_specs: Arc::new(tool_specs),
        }
    }

    /// İsteği damgalar: boş alanları config/registry değerleriyle doldurur.
    fn stamp(&self, mut request: CompletionRequest) -> CompletionRequest {
        if request.model.is_empty() {
            if let Some(model) = self.model.clone() {
                request.model = model;
            }
        }
        if request.tools.is_empty() && !self.tool_specs.is_empty() {
            request.tools = (*self.tool_specs).clone();
        }
        request
    }
}

#[async_trait]
impl ModelGateway for StampingGateway {
    async fn complete(&self, request: CompletionRequest) -> anyhow::Result<CompletionResponse> {
        self.inner.complete(self.stamp(request)).await
    }

    async fn stream(&self, request: CompletionRequest) -> anyhow::Result<EventStream> {
        self.inner.stream(self.stamp(request)).await
    }
}

impl std::fmt::Debug for StampingGateway {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StampingGateway")
            .field("model", &self.model)
            .field("tool_schemas", &self.tool_specs.len())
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

    fn spec(name: &str) -> ToolSpec {
        ToolSpec::new(name, "test tool", serde_json::json!({"type": "object"}))
    }

    #[test]
    fn stamping_gateway_fills_empty_model() {
        let gateway = StampingGateway::new(
            Arc::new(RuntimeModelGateway::mock()),
            Some("genel".to_owned()),
            vec![],
        );
        let stamped = gateway.stamp(CompletionRequest::new(String::new(), vec![]));
        assert_eq!(stamped.model, "genel");
    }

    #[test]
    fn stamping_gateway_never_overrides_explicit_values() {
        let gateway = StampingGateway::new(
            Arc::new(RuntimeModelGateway::mock()),
            Some("genel".to_owned()),
            vec![spec("list_dir"), spec("read_file")],
        );
        // Açık model + açık tool listesi aynen korunur (ezilme yok, ekleme yok).
        let request = CompletionRequest::new("acik-model".to_owned(), vec![]);
        let request = request.with_tools(vec![spec("ozel-tool")]);
        let stamped = gateway.stamp(request);
        assert_eq!(stamped.model, "acik-model");
        assert_eq!(stamped.tools.len(), 1);
        assert_eq!(stamped.tools[0].name, "ozel-tool");
    }

    #[test]
    fn stamping_gateway_skips_mock_model_stamp() {
        let gateway = StampingGateway::new(
            Arc::new(RuntimeModelGateway::mock()),
            Some("mock".to_owned()),
            vec![],
        );
        let stamped = gateway.stamp(CompletionRequest::new(String::new(), vec![]));
        assert_eq!(stamped.model, "");
        assert!(stamped.tools.is_empty());
    }

    #[test]
    fn stamping_gateway_attaches_tool_specs_when_empty() {
        let gateway = StampingGateway::new(
            Arc::new(RuntimeModelGateway::mock()),
            None,
            vec![spec("read_file"), spec("shell")],
        );
        let stamped = gateway.stamp(CompletionRequest::new(String::new(), vec![]));
        assert_eq!(stamped.tools.len(), 2);
        assert_eq!(stamped.tools[0].name, "read_file");
    }
}
