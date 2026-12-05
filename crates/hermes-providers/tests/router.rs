//! ProviderRouter sözleşme testleri — tamamen offline (sahte provider'lar).
//!
//! Kaplanan senaryolar:
//! (a) strateji seçimi: first_available / cheapest / lowest_latency /
//!     quality sıralamaları,
//! (b) router ModelProvider yüzeyi: primary 500 → ikinciden yanıt; health
//!     kayıtları (başarı latency EWMA'sı, hata sayacı) işlenir,
//! (c) model ekleme: hedefin model alanı isteği ezer,
//! (d) config serde: bilinmeyen alan reddi, strateji adları.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use hermes_core::{
    CompletionRequest, CompletionResponse, EventStream, Message, ModelProvider,
    ProviderCapabilities, StopReason, StreamEvent, Usage,
};
use hermes_providers::{
    ClassifiedFailure, DefaultFailureClassifier, FailureClass, HealthTracker, ProviderRegistry,
    ProviderRouter, RouteTarget, RouterConfig, RoutingStrategy,
};

/// Sabit davranışlı sahte provider (router testleri için).
struct FakeProvider {
    id: String,
    capabilities: ProviderCapabilities,
    reply: Reply,
}

enum Reply {
    Text(&'static str),
    Fail(FailureClass, &'static str),
}

impl FakeProvider {
    fn text(id: &str, text: &'static str) -> Self {
        Self {
            id: id.to_string(),
            capabilities: ProviderCapabilities::default(),
            reply: Reply::Text(text),
        }
    }

    fn failing(id: &str, class: FailureClass, message: &'static str) -> Self {
        Self {
            id: id.to_string(),
            capabilities: ProviderCapabilities::default(),
            reply: Reply::Fail(class, message),
        }
    }

    fn with_capabilities(mut self, capabilities: ProviderCapabilities) -> Self {
        self.capabilities = capabilities;
        self
    }
}

#[async_trait]
impl ModelProvider for FakeProvider {
    fn id(&self) -> &str {
        &self.id
    }

    fn capabilities(&self) -> ProviderCapabilities {
        self.capabilities
    }

    async fn complete(&self, _request: &CompletionRequest) -> anyhow::Result<CompletionResponse> {
        match &self.reply {
            Reply::Text(text) => Ok(CompletionResponse {
                content: text.to_string(),
                stop_reason: StopReason::Stop,
                usage: Usage {
                    input_tokens: 1,
                    output_tokens: 1,
                    ..Usage::default()
                },
                ..CompletionResponse::default()
            }),
            Reply::Fail(class, message) => {
                Err(anyhow::Error::new(ClassifiedFailure::new(*class, *message)))
            }
        }
    }

    async fn stream(&self, _request: &CompletionRequest) -> anyhow::Result<EventStream> {
        match &self.reply {
            Reply::Text(_) => Ok(Box::pin(futures::stream::iter(vec![
                Ok(StreamEvent::Start { model: None }),
                Ok(StreamEvent::Finish {
                    stop_reason: StopReason::Stop,
                    usage: Usage::default(),
                }),
            ]))),
            Reply::Fail(class, message) => {
                Err(anyhow::Error::new(ClassifiedFailure::new(*class, *message)))
            }
        }
    }
}

fn request() -> CompletionRequest {
    CompletionRequest::new("istek-modeli", vec![Message::user("selam")])
}

fn registry_with(providers: Vec<FakeProvider>) -> Arc<ProviderRegistry> {
    let registry = Arc::new(ProviderRegistry::new());
    for provider in providers {
        registry.register(provider.id().to_string(), Arc::new(provider));
    }
    registry
}

fn router_with(registry: Arc<ProviderRegistry>, config: RouterConfig) -> ProviderRouter {
    ProviderRouter::new(registry, config)
}

fn config(strategy: RoutingStrategy, providers: &[&str]) -> RouterConfig {
    RouterConfig {
        strategy,
        routes: providers
            .iter()
            .map(|name| RouteTarget {
                provider: (*name).to_string(),
                model: None,
                cost_rank: None,
                quality_rank: None,
            })
            .collect(),
    }
}

async fn first_available_answer(router: &ProviderRouter) -> String {
    router.complete(&request()).await.unwrap().content
}

#[tokio::test]
async fn first_available_keeps_config_order() {
    let registry = registry_with(vec![
        FakeProvider::text("a", "a-yanıtı"),
        FakeProvider::text("b", "b-yanıtı"),
    ]);
    let router = router_with(
        registry,
        config(RoutingStrategy::FirstAvailable, &["a", "b"]),
    );
    assert_eq!(first_available_answer(&router).await, "a-yanıtı");

    // Sıra değişince yanıt kaynağı değişir (config sırası korunur).
    let registry = registry_with(vec![
        FakeProvider::text("a", "a-yanıtı"),
        FakeProvider::text("b", "b-yanıtı"),
    ]);
    let router = router_with(
        registry,
        config(RoutingStrategy::FirstAvailable, &["b", "a"]),
    );
    assert_eq!(first_available_answer(&router).await, "b-yanıtı");
}

#[tokio::test]
async fn cheapest_orders_by_cost_rank() {
    let registry = registry_with(vec![
        FakeProvider::text("pahali", "pahalı"),
        FakeProvider::text("ucuz", "ucuz"),
        FakeProvider::text("bilinmeyen", "bilinmeyen"),
    ]);
    let mut config = config(RoutingStrategy::Cheapest, &["pahali", "ucuz", "bilinmeyen"]);
    config.routes[0].cost_rank = Some(5.0);
    config.routes[1].cost_rank = Some(1.0);
    // routes[2] cost_rank yok → bilinenlerin arkasına sabitlenir.
    let router = router_with(registry, config);
    assert_eq!(first_available_answer(&router).await, "ucuz");
}

#[tokio::test]
async fn lowest_latency_orders_by_health_ewma() {
    let registry = registry_with(vec![
        FakeProvider::text("yavas", "yavaş"),
        FakeProvider::text("hizli", "hızlı"),
    ]);
    let health = Arc::new(HealthTracker::new());
    health.record_success("yavas", Duration::from_millis(800));
    health.record_success("hizli", Duration::from_millis(30));

    let router = ProviderRouter::with_parts(
        registry,
        config(RoutingStrategy::LowestLatency, &["yavas", "hizli"]),
        health,
        Arc::new(DefaultFailureClassifier),
    );
    assert_eq!(first_available_answer(&router).await, "hızlı");
}

#[tokio::test]
async fn quality_orders_by_quality_rank_descending() {
    let registry = registry_with(vec![
        FakeProvider::text("orta", "orta"),
        FakeProvider::text("kaliteli", "kaliteli"),
    ]);
    let mut config = config(RoutingStrategy::Quality, &["orta", "kaliteli"]);
    config.routes[0].quality_rank = Some(5);
    config.routes[1].quality_rank = Some(9);
    let router = router_with(registry, config);
    assert_eq!(first_available_answer(&router).await, "kaliteli");
}

#[tokio::test]
async fn primary_500_falls_back_and_records_health() {
    let registry = registry_with(vec![
        FakeProvider::failing("birincil", FailureClass::Server, "sunucu hatası: 500"),
        FakeProvider::text("yedek", "yedekten geldi"),
    ]);
    let router = router_with(
        registry,
        config(RoutingStrategy::FirstAvailable, &["birincil", "yedek"]),
    );

    let response = router.complete(&request()).await.unwrap();
    assert_eq!(response.content, "yedekten geldi");

    // Health kayıtları: birincil hata aldı, yedek başarı aldı.
    assert!(router.health().score("birincil") < 1.0);
    assert!(router.health().latency("yedek").is_some());
}

#[tokio::test]
async fn router_is_a_model_provider() {
    let registry = registry_with(vec![FakeProvider::text("tek", "tek yanıt")]);
    let router = router_with(registry, config(RoutingStrategy::FirstAvailable, &["tek"]));
    assert_eq!(ModelProvider::id(&router), "provider-router");

    let response = ModelProvider::complete(&router, &request()).await.unwrap();
    assert_eq!(response.content, "tek yanıt");

    // Yetenek beyanı birincil hedeften gelir.
    let registry = registry_with(vec![FakeProvider::text("tek", "tek").with_capabilities(
        ProviderCapabilities {
            tool_calling: true,
            ..ProviderCapabilities::default()
        },
    )]);
    let router = router_with(registry, config(RoutingStrategy::FirstAvailable, &["tek"]));
    assert!(ModelProvider::capabilities(&router).tool_calling);
}

#[tokio::test]
async fn target_model_overrides_request_model() {
    // Sahte provider istek modelini yanıta koyar; hedef modeli ezme
    // davranışı böyle doğrulanır.
    struct EchoModel;
    #[async_trait]
    impl ModelProvider for EchoModel {
        fn id(&self) -> &str {
            "echo"
        }
        fn capabilities(&self) -> ProviderCapabilities {
            ProviderCapabilities::default()
        }
        async fn complete(
            &self,
            request: &CompletionRequest,
        ) -> anyhow::Result<CompletionResponse> {
            Ok(CompletionResponse {
                content: request.model.clone(),
                ..CompletionResponse::default()
            })
        }
        async fn stream(&self, _request: &CompletionRequest) -> anyhow::Result<EventStream> {
            unreachable!()
        }
    }

    let registry = Arc::new(ProviderRegistry::new());
    registry.register("echo", Arc::new(EchoModel));

    let mut config = config(RoutingStrategy::FirstAvailable, &["echo"]);
    config.routes[0].model = Some("hedef-model".to_string());
    let router = router_with(registry, config);

    let response = router.complete(&request()).await.unwrap();
    assert_eq!(response.content, "hedef-model");
}

#[tokio::test]
async fn unknown_route_names_are_skipped_not_fatal() {
    // Config'te registry'de olmayan ad varsa: hedef atlanır, kalan
    // hedeflerle çalışmaya devam edilir.
    let registry = registry_with(vec![FakeProvider::text("var-olan", "çalıştı")]);
    let router = router_with(
        registry,
        config(
            RoutingStrategy::FirstAvailable,
            &["yok-boyle-provider", "var-olan"],
        ),
    );
    assert_eq!(first_available_answer(&router).await, "çalıştı");
}

#[tokio::test]
async fn router_stream_falls_back_on_open_failure() {
    let registry = registry_with(vec![
        FakeProvider::failing("kopuk", FailureClass::Timeout, "zaman aşımı"),
        FakeProvider::text("saglikli", "akar"),
    ]);
    let router = router_with(
        registry,
        config(RoutingStrategy::FirstAvailable, &["kopuk", "saglikli"]),
    );

    let mut stream = ModelProvider::stream(&router, &request()).await.unwrap();
    let mut events = Vec::new();
    while let Some(item) = futures::StreamExt::next(&mut stream).await {
        events.push(item.unwrap());
    }
    assert_eq!(events.len(), 2);
    assert!(matches!(events[1], StreamEvent::Finish { .. }));
    assert!(router.health().score("kopuk") < 1.0);
}

#[test]
fn config_deserializes_strategies_and_rejects_unknown_fields() {
    let config: RouterConfig = serde_json::from_str(
        r#"{
            "strategy": "lowest_latency",
            "routes": [
                { "provider": "openai", "model": "gpt-x", "cost_rank": 2.5 },
                { "provider": "ollama" }
            ]
        }"#,
    )
    .unwrap();
    assert_eq!(config.strategy, RoutingStrategy::LowestLatency);
    assert_eq!(config.routes.len(), 2);
    assert_eq!(config.routes[0].model.as_deref(), Some("gpt-x"));
    assert_eq!(config.routes[0].cost_rank, Some(2.5));
    assert_eq!(config.routes[1].model, None);

    // Bilinmeyen alan → hata (deny_unknown_fields).
    let bad = serde_json::from_str::<RouterConfig>(r#"{ "strateji": "x" }"#);
    assert!(bad.is_err());

    // Boş config varsayılanlarla geçerli.
    let empty: RouterConfig = serde_json::from_str("{}").unwrap();
    assert_eq!(empty.strategy, RoutingStrategy::FirstAvailable);
    assert!(empty.routes.is_empty());
}

#[test]
fn strategy_serde_uses_snake_case() {
    let pairs = [
        (RoutingStrategy::FirstAvailable, "\"first_available\""),
        (RoutingStrategy::Cheapest, "\"cheapest\""),
        (RoutingStrategy::LowestLatency, "\"lowest_latency\""),
        (RoutingStrategy::Quality, "\"quality\""),
    ];
    for (strategy, wire) in pairs {
        assert_eq!(serde_json::to_string(&strategy).unwrap(), wire);
    }
}
