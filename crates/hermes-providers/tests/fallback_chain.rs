//! FallbackChain sözleşme testleri — tamamen offline (sahte provider'lar).
//!
//! Kaplanan senaryolar:
//! (a) ilk provider 500 (Server) → ikinciden yanıt gelir,
//! (b) tüm hedefler başarısız → SON hata yüzeye taşınır,
//! (c) terminal sınıf (ContextOverflow) zinciri anında durdurur — sonraki
//!     hedefe gidilmez (istek sayısıyla doğrulanır),
//! (d) zincirin ModelProvider yüzeyi: id + ilk hedefin capabilities'i,
//! (e) stream yolu: ilk hedef akış açamazsa ikinciden açılır.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use async_trait::async_trait;
use hermes_core::{
    CompletionRequest, CompletionResponse, EventStream, Message, ModelProvider,
    ProviderCapabilities, StopReason, StreamEvent, Usage,
};
use hermes_providers::{ClassifiedFailure, DefaultFailureClassifier, FailureClass, FallbackChain};

/// İstekleri sayan sahte provider: her çağrı `calls` sayacını artırır.
struct CountingProvider {
    id: String,
    capabilities: ProviderCapabilities,
    calls: Arc<AtomicUsize>,
    reply: Reply,
}

enum Reply {
    Text(&'static str),
    Fail(FailureClass, &'static str),
}

impl CountingProvider {
    fn text(id: &str, text: &'static str) -> (Self, Arc<AtomicUsize>) {
        let calls = Arc::new(AtomicUsize::new(0));
        (
            Self {
                id: id.to_string(),
                capabilities: ProviderCapabilities::default(),
                calls: calls.clone(),
                reply: Reply::Text(text),
            },
            calls,
        )
    }

    fn failing(id: &str, class: FailureClass, message: &'static str) -> (Self, Arc<AtomicUsize>) {
        let calls = Arc::new(AtomicUsize::new(0));
        (
            Self {
                id: id.to_string(),
                capabilities: ProviderCapabilities::default(),
                calls: calls.clone(),
                reply: Reply::Fail(class, message),
            },
            calls,
        )
    }

    /// Yetenek beyanı atanmış sahte (builder).
    fn with_capabilities(mut self, capabilities: ProviderCapabilities) -> Self {
        self.capabilities = capabilities;
        self
    }
}

#[async_trait]
impl ModelProvider for CountingProvider {
    fn id(&self) -> &str {
        &self.id
    }

    fn capabilities(&self) -> ProviderCapabilities {
        self.capabilities
    }

    async fn complete(&self, _request: &CompletionRequest) -> anyhow::Result<CompletionResponse> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        match &self.reply {
            Reply::Text(text) => Ok(CompletionResponse {
                content: text.to_string(),
                stop_reason: StopReason::Stop,
                usage: Usage::default(),
                ..CompletionResponse::default()
            }),
            Reply::Fail(class, message) => {
                Err(anyhow::Error::new(ClassifiedFailure::new(*class, *message)))
            }
        }
    }

    async fn stream(&self, _request: &CompletionRequest) -> anyhow::Result<EventStream> {
        self.calls.fetch_add(1, Ordering::SeqCst);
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
    CompletionRequest::new("test-model", vec![Message::user("selam")])
}

fn chain_of(providers: Vec<Arc<dyn ModelProvider>>) -> FallbackChain {
    FallbackChain::new(providers, Arc::new(DefaultFailureClassifier))
}

#[tokio::test]
async fn first_provider_500_falls_back_to_second() {
    let (broken, broken_calls) = CountingProvider::failing(
        "primary",
        FailureClass::Server,
        "sunucu hatası: 500",
    );
    let (healthy, healthy_calls) = CountingProvider::text("secondary", "ikinciden geldi");

    let chain = chain_of(vec![Arc::new(broken), Arc::new(healthy)]);
    let response = chain.complete(&request()).await.unwrap();

    assert_eq!(response.content, "ikinciden geldi");
    assert_eq!(broken_calls.load(Ordering::SeqCst), 1);
    assert_eq!(healthy_calls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn all_targets_failing_surfaces_last_error() {
    let (first, _) =
        CountingProvider::failing("bir", FailureClass::Server, "sunucu hatası: bir");
    let (second, _) =
        CountingProvider::failing("iki", FailureClass::Network, "ağ hatası: iki");

    let chain = chain_of(vec![Arc::new(first), Arc::new(second)]);
    let error = chain.complete(&request()).await.unwrap_err();

    // SON hata (ikincinin) yüzeye taşınır.
    assert!(error.to_string().contains("ağ hatası: iki"));
}

#[tokio::test]
async fn context_overflow_stops_the_chain_immediately() {
    let (overflow, overflow_calls) = CountingProvider::failing(
        "bir",
        FailureClass::ContextOverflow,
        "bağlam penceresi aşıldı",
    );
    let (healthy, healthy_calls) = CountingProvider::text("iki", "ulaşılmaz");

    let chain = chain_of(vec![Arc::new(overflow), Arc::new(healthy)]);
    let error = chain.complete(&request()).await.unwrap_err();

    // Sert kural: bağlam taşması failover DEĞİLDİR; ikinci hedefe hiç
    // gidilmez.
    assert!(error.to_string().contains("bağlam penceresi"));
    assert_eq!(overflow_calls.load(Ordering::SeqCst), 1);
    assert_eq!(healthy_calls.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn auth_failure_moves_to_next_target() {
    let (bad_key, bad_key_calls) =
        CountingProvider::failing("bir", FailureClass::Auth, "kimlik doğrulama hatası");
    let (healthy, _) = CountingProvider::text("iki", "devam");

    let chain = chain_of(vec![Arc::new(bad_key), Arc::new(healthy)]);
    let response = chain.complete(&request()).await.unwrap();
    assert_eq!(response.content, "devam");
    assert_eq!(bad_key_calls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn chain_surface_is_model_provider() {
    // Zincirin yetenek beyanı İLK hedeften gelir.
    let capabilities = ProviderCapabilities {
        tool_calling: true,
        ..ProviderCapabilities::default()
    };
    let (first_provider, _) = CountingProvider::text("bir", "metin");
    let first = first_provider.with_capabilities(capabilities);
    let (second, _) = CountingProvider::text("iki", "metin");

    let chain = chain_of(vec![Arc::new(first), Arc::new(second)]);
    assert_eq!(ModelProvider::id(&chain), "fallback-chain");
    assert!(ModelProvider::capabilities(&chain).tool_calling);
}

#[tokio::test]
async fn stream_falls_back_to_next_target_on_open_failure() {
    let (broken, broken_calls) =
        CountingProvider::failing("bir", FailureClass::RateLimited, "hız sınırı: 429");
    let (healthy, healthy_calls) = CountingProvider::text("iki", "akar");

    let chain = chain_of(vec![Arc::new(broken), Arc::new(healthy)]);
    let mut stream = chain.stream(&request()).await.unwrap();

    let mut events = Vec::new();
    while let Some(item) = futures::StreamExt::next(&mut stream).await {
        events.push(item.unwrap());
    }
    // İkincinin akışı açıldı; tam olay seti geldi.
    assert_eq!(events.len(), 2);
    assert!(matches!(events[0], StreamEvent::Start { .. }));
    assert!(matches!(events[1], StreamEvent::Finish { .. }));
    assert_eq!(broken_calls.load(Ordering::SeqCst), 1);
    assert_eq!(healthy_calls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn empty_chain_reports_clear_error() {
    let chain = chain_of(Vec::new());
    let error = chain.complete(&request()).await.unwrap_err();
    assert!(error.to_string().contains("boş"));
}
