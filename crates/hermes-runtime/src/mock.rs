//! Offline demolar ve testler için mock provider/tool gerçeklemeleri.
//!
//! [`MockModelProvider`] çekirdek [`hermes_core::ModelProvider`] sözleşmesini
//! uygular: isteğe bakmaksızın senaryodaki yanıtları sırayla döner, senaryo
//! tükenince deterministik bir "yankı" yanıtı verir. `hermes run` bu provider
//! ile tamamen offline çalışır (Gün 7 demosu).

use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use async_trait::async_trait;

use hermes_core::{
    CompletionRequest, CompletionResponse, EventStream, ModelProvider, ProviderCapabilities,
    RiskClass, Role, StopReason, StreamEvent, ToolCategory, ToolDefinition, ToolOutput, Usage,
};
use hermes_providers::FailureClass;
use serde_json::json;

/// Mock provider'ın sabit kullanım raporu (belirleyici demolar için).
pub const MOCK_USAGE: Usage = Usage {
    input_tokens: 10,
    output_tokens: 8,
    reasoning_tokens: 0,
    cache_read_tokens: 0,
    cache_write_tokens: 0,
};

/// Senaryolu mock provider.
///
/// - [`MockModelProvider::new`]: boş senaryo — her çağrı yankı yanıtı verir.
/// - [`MockModelProvider::scripted`]: yanıtlar sırayla döner; bittikten sonra
///   yankı davranışına düşer (beklenmedik fazladan çağrılar turn'i kilitmez).
#[derive(Debug, Default)]
pub struct MockModelProvider {
    script: Mutex<VecDeque<CompletionResponse>>,
}

impl MockModelProvider {
    /// Boş senaryolu (yalnız yankı) mock kurar.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Verilen yanıtları sırayla döndüren senaryolu mock kurar.
    #[must_use]
    pub fn scripted(responses: Vec<CompletionResponse>) -> Self {
        Self {
            script: Mutex::new(responses.into()),
        }
    }
}

/// Yankı yanıtı: istekteki son kullanıcı mesajını deterministik şablonla
/// çevirir (mock olduğunu açıkça işaretler). [`MockModelProvider`] ve
/// [`FaultProvider`] ortak kullanır.
fn echo_response(request: &CompletionRequest) -> CompletionResponse {
    let user_text = request
        .messages
        .iter()
        .rev()
        .find(|message| message.role == Role::User)
        .map_or_else(|| "(boş girdi)".to_owned(), hermes_core::Message::text);
    CompletionResponse {
        content: format!("MOCK: {user_text}"),
        stop_reason: StopReason::Stop,
        usage: MOCK_USAGE,
        ..CompletionResponse::default()
    }
}

#[async_trait]
impl ModelProvider for MockModelProvider {
    fn id(&self) -> &str {
        "mock"
    }

    fn capabilities(&self) -> ProviderCapabilities {
        ProviderCapabilities {
            tool_calling: true,
            parallel_tool_calls: false,
            streaming_tool_calls: false,
            vision: false,
            audio_input: false,
            structured_output: false,
            prompt_caching: false,
            max_context_tokens: Some(8_192),
        }
    }

    async fn complete(&self, request: &CompletionRequest) -> anyhow::Result<CompletionResponse> {
        let next = match self.script.lock() {
            Ok(mut guard) => guard.pop_front(),
            Err(poisoned) => poisoned.into_inner().pop_front(),
        };
        Ok(next.unwrap_or_else(|| echo_response(request)))
    }

    async fn stream(&self, request: &CompletionRequest) -> anyhow::Result<EventStream> {
        let text = echo_response(request).content;
        let events: Vec<anyhow::Result<StreamEvent>> = vec![
            Ok(StreamEvent::Start {
                model: Some("mock".to_owned()),
            }),
            Ok(StreamEvent::TextDelta { delta: text }),
            Ok(StreamEvent::Finish {
                stop_reason: StopReason::Stop,
                usage: MOCK_USAGE,
            }),
        ];
        Ok(Box::pin(futures::stream::iter(events)))
    }
}

/// Tek sabit metin döndüren mock tool (test ve demo registry'leri için).
///
/// `ReadOnly` risk sınıfıyla kaydedilir: onay akışı olmadan çalışır.
#[derive(Debug, Clone)]
pub struct MockTool {
    definition: ToolDefinition,
    output: String,
}

impl MockTool {
    /// `echo` tool'u: çağrı argümanlarını metin olarak geri döndürür.
    #[must_use]
    pub fn echo() -> Self {
        Self::named("echo", "mock echo tool'u")
    }

    /// Ada göre mock tool kurar; çıktı `"<ad>: <argümanlar>"` şablonudur.
    #[must_use]
    pub fn named(name: &str, description: &str) -> Self {
        Self {
            definition: ToolDefinition {
                name: name.to_owned(),
                description: description.to_owned(),
                parameters: json!({"type": "object"}),
                category: ToolCategory::System,
                risk: RiskClass::ReadOnly,
                read_only: true,
                max_result_chars: 2_000,
                default_timeout: Some(Duration::from_secs(5)),
            },
            output: String::new(),
        }
    }

    /// Yüksek riskli (High, salt-okuma DEĞİL) mock tool kurar; onay akışı
    /// testlerinde politikanın `RequireApproval` yolunu tetikler.
    #[must_use]
    pub fn high_risk(name: &str, description: &str) -> Self {
        Self {
            definition: ToolDefinition {
                name: name.to_owned(),
                description: description.to_owned(),
                parameters: json!({"type": "object"}),
                category: ToolCategory::System,
                risk: RiskClass::High,
                read_only: false,
                max_result_chars: 2_000,
                default_timeout: Some(Duration::from_secs(5)),
            },
            output: String::new(),
        }
    }

    /// Sabit çıktı metni ayarlar (`<ad>: <argüman>` şablonu yerine).
    #[must_use]
    pub fn with_output(mut self, output: impl Into<String>) -> Self {
        self.output = output.into();
        self
    }
}

#[async_trait]
impl hermes_core::Tool for MockTool {
    fn definition(&self) -> &ToolDefinition {
        &self.definition
    }

    async fn call(
        &self,
        call: &hermes_core::ToolCall,
        _ctx: &hermes_core::ToolExecContext,
    ) -> anyhow::Result<ToolOutput> {
        if self.output.is_empty() {
            Ok(ToolOutput::ok_text(format!(
                "{}: {}",
                self.definition.name, call.arguments
            )))
        } else {
            Ok(ToolOutput::ok_text(self.output.clone()))
        }
    }
}

/// [`FaultProvider`] için tek senaryo adımı: provider bir
/// `complete`/`stream` çağrısında ne yapar? (Senaryo 7/10 — PLAN §13.)
#[derive(Debug, Clone)]
pub enum FaultStep {
    /// Normal yankı yanıtı (sağlıklı hedef davranışı).
    Echo,
    /// `hold_ms` kadar bekler, sonra yankı yanıtı döner (yavaş/asılı hedef;
    /// istemci-taraflı bütçe ile timeout senaryosunun birincil hedefi).
    Hold {
        /// Bekleme süresi (ms).
        hold_ms: u64,
    },
    /// `hold_ms` kadar bekledikten sonra sınıflı hata döner.
    DelayedFailure {
        /// Hataya gecikme (ms).
        hold_ms: u64,
        /// Zincir sınıfı ([`hermes_providers::FailureClass`]).
        class: FailureClass,
        /// Hata metni.
        message: String,
    },
    /// Beklemeden sınıflı hata döner (anlık 5xx / bağlantı reddi simülasyonu).
    ImmediateFailure {
        /// Zincir sınıfı ([`hermes_providers::FailureClass`]).
        class: FailureClass,
        /// Hata metni.
        message: String,
    },
    /// Akış: `deltas` kadar metin olayı verdikten sonra bağlantı kopması
    /// (yarı-yanıt) hata öğesiyle biter (docs/04 §4.3: orta-akış failover
    /// P0'da yapılmaz — hata öğe olarak akar).
    PartialStream {
        /// Hata öncesindeki metin delta sayısı.
        deltas: usize,
    },
}

fn classified_failure(class: FailureClass, message: String) -> anyhow::Error {
    anyhow::Error::new(hermes_providers::ClassifiedFailure::new(class, message))
}

async fn hold_for(hold_ms: u64) {
    tokio::time::sleep(Duration::from_millis(hold_ms)).await;
}

/// Senaryolu ARIZA provider'ı: [`MockModelProvider`] yankı sözleşmesine ek
/// olarak ölçülebilir arıza davranışları üretir (senaryo 7/10 ölçüm hattı;
/// tests/provider_faults_wiremock.rs gerçek HTTP tarafını ayrıca doğrular).
///
/// Script tükenince yankıya düşer ([`MockModelProvider`] ile aynı kural:
/// beklenmedik fazladan çağrı turn'i kilitler ama hata üretmez).
#[derive(Debug)]
pub struct FaultProvider {
    label: String,
    steps: Mutex<VecDeque<FaultStep>>,
    calls: AtomicUsize,
}

impl FaultProvider {
    /// Etiket + adım dizisiyle kurar.
    #[must_use]
    pub fn new(label: impl Into<String>, steps: Vec<FaultStep>) -> Self {
        Self {
            label: label.into(),
            steps: Mutex::new(steps.into()),
            calls: AtomicUsize::new(0),
        }
    }

    /// Bugüne kadar alınan `complete`/`stream` çağrısı sayısı (senaryo 7'de
    /// zincirin hedef deneme sayısını türetmek için).
    #[must_use]
    pub fn call_count(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }

    fn next_step(&self) -> FaultStep {
        let step = match self.steps.lock() {
            Ok(mut guard) => guard.pop_front(),
            Err(poisoned) => poisoned.into_inner().pop_front(),
        };
        step.unwrap_or(FaultStep::Echo)
    }
}

#[async_trait]
impl ModelProvider for FaultProvider {
    fn id(&self) -> &str {
        &self.label
    }

    fn capabilities(&self) -> ProviderCapabilities {
        MockModelProvider::new().capabilities()
    }

    async fn complete(&self, request: &CompletionRequest) -> anyhow::Result<CompletionResponse> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        match self.next_step() {
            FaultStep::Echo => Ok(echo_response(request)),
            FaultStep::Hold { hold_ms } => {
                hold_for(hold_ms).await;
                Ok(echo_response(request))
            }
            FaultStep::DelayedFailure {
                hold_ms,
                class,
                message,
            } => {
                hold_for(hold_ms).await;
                Err(classified_failure(class, message))
            }
            FaultStep::ImmediateFailure { class, message } => {
                Err(classified_failure(class, message))
            }
            // Yarı-yanıt bir AKIŞ davranışıdır; complete sözleşmesinde yankı.
            FaultStep::PartialStream { .. } => Ok(echo_response(request)),
        }
    }

    async fn stream(&self, request: &CompletionRequest) -> anyhow::Result<EventStream> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        match self.next_step() {
            FaultStep::Echo => {
                let text = echo_response(request).content;
                Ok(Box::pin(futures::stream::iter(vec![
                    Ok(StreamEvent::Start {
                        model: Some("mock".to_owned()),
                    }),
                    Ok(StreamEvent::TextDelta { delta: text }),
                    Ok(StreamEvent::Finish {
                        stop_reason: StopReason::Stop,
                        usage: MOCK_USAGE,
                    }),
                ])))
            }
            FaultStep::Hold { hold_ms } => {
                hold_for(hold_ms).await;
                let text = echo_response(request).content;
                Ok(Box::pin(futures::stream::iter(vec![
                    Ok(StreamEvent::Start {
                        model: Some("mock".to_owned()),
                    }),
                    Ok(StreamEvent::TextDelta { delta: text }),
                    Ok(StreamEvent::Finish {
                        stop_reason: StopReason::Stop,
                        usage: MOCK_USAGE,
                    }),
                ])))
            }
            FaultStep::DelayedFailure {
                hold_ms,
                class,
                message,
            } => {
                hold_for(hold_ms).await;
                Err(classified_failure(class, message))
            }
            FaultStep::ImmediateFailure { class, message } => {
                Err(classified_failure(class, message))
            }
            FaultStep::PartialStream { deltas } => {
                // Akış açılır, `deltas` kadar metin olayı akar, sonra bağlantı
                // kopması hata ÖĞESİ olarak biter (failover için açılış
                // hatası DEĞİLDİR — zincir bu hatayı sonraki hedefe aktarmaz).
                let mut events: Vec<anyhow::Result<StreamEvent>> = Vec::with_capacity(deltas + 2);
                events.push(Ok(StreamEvent::Start {
                    model: Some("mock".to_owned()),
                }));
                for index in 0..deltas {
                    events.push(Ok(StreamEvent::TextDelta {
                        delta: format!("yarı-{index}"),
                    }));
                }
                events.push(Err(anyhow::anyhow!(
                    "ağ hatası: bağlantı koptu (yarı yanıt)"
                )));
                Ok(Box::pin(futures::stream::iter(events)))
            }
        }
    }
}

/// Çağrı sayacı sarmalayıcı: içteki provider'ın `complete`/`stream`
/// çağrılarını sayar. Senaryo 7 "attempts" metriği için: zincir kendisi
/// deneme sayısı bildirmez; sarmalayıcılar zincirin gerçek hedef deneme
/// davranışını dışarıdan ölçülebilir kılar.
pub struct CountingProvider {
    label: String,
    inner: Arc<dyn ModelProvider>,
    calls: AtomicUsize,
}

/// Manuel Debug: trait nesnesi (`dyn ModelProvider`) `Debug` olmadığı için
/// derive yerine yalnız etiket + sayaç basılır.
impl std::fmt::Debug for CountingProvider {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CountingProvider")
            .field("label", &self.label)
            .field("calls", &self.calls.load(Ordering::SeqCst))
            .finish_non_exhaustive()
    }
}

impl CountingProvider {
    /// Etiket + içteki provider ile kurar.
    #[must_use]
    pub fn new(label: impl Into<String>, inner: Arc<dyn ModelProvider>) -> Self {
        Self {
            label: label.into(),
            inner,
            calls: AtomicUsize::new(0),
        }
    }

    /// Bugüne kadarki çağrı sayısı.
    #[must_use]
    pub fn call_count(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
}

#[async_trait]
impl ModelProvider for CountingProvider {
    fn id(&self) -> &str {
        &self.label
    }

    fn capabilities(&self) -> ProviderCapabilities {
        self.inner.capabilities()
    }

    async fn complete(&self, request: &CompletionRequest) -> anyhow::Result<CompletionResponse> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.inner.complete(request).await
    }

    async fn stream(&self, request: &CompletionRequest) -> anyhow::Result<EventStream> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.inner.stream(request).await
    }
}

/// İstemci-taraflı bütçe sarmalayıcı: içteki provider'ın çağrısını `budget`
/// ile sınırlar; süre aşımı [`FailureClass::Timeout`] sınıflı hataya dönüşür
/// (senaryo 7 timeout ayağı; docs/04 §4.1 istemci bütçesi — zincir kendisi
/// bütçe uygulamaz, bu katman uygular).
pub struct DeadlineProvider {
    label: String,
    inner: Arc<dyn ModelProvider>,
    budget: Duration,
}

/// Manuel Debug: trait nesnesi `Debug` olmadığı için etiket + bütçe basılır.
impl std::fmt::Debug for DeadlineProvider {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DeadlineProvider")
            .field("label", &self.label)
            .field("budget", &self.budget)
            .finish_non_exhaustive()
    }
}

impl DeadlineProvider {
    /// Etiket + içteki provider + bütçeyle kurar.
    #[must_use]
    pub fn new(label: impl Into<String>, inner: Arc<dyn ModelProvider>, budget: Duration) -> Self {
        Self {
            label: label.into(),
            inner,
            budget,
        }
    }
}

#[async_trait]
impl ModelProvider for DeadlineProvider {
    fn id(&self) -> &str {
        &self.label
    }

    fn capabilities(&self) -> ProviderCapabilities {
        self.inner.capabilities()
    }

    async fn complete(&self, request: &CompletionRequest) -> anyhow::Result<CompletionResponse> {
        let label = self.label.clone();
        tokio::time::timeout(self.budget, self.inner.complete(request))
            .await
            .map_err(|_| {
                classified_failure(
                    FailureClass::Timeout,
                    format!(
                        "zaman aşımı: {label} bütçesi ({:?}) içinde yanıt gelmedi",
                        self.budget
                    ),
                )
            })?
    }

    async fn stream(&self, request: &CompletionRequest) -> anyhow::Result<EventStream> {
        let label = self.label.clone();
        tokio::time::timeout(self.budget, self.inner.stream(request))
            .await
            .map_err(|_| {
                classified_failure(
                    FailureClass::Timeout,
                    format!(
                        "zaman aşımı: {label} bütçesi ({:?}) içinde akış açılmadı",
                        self.budget
                    ),
                )
            })?
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use futures::StreamExt;
    use hermes_core::{Message, Tool as _};

    fn request_with_user(text: &str) -> CompletionRequest {
        CompletionRequest::new("mock", vec![Message::user(text)])
    }

    #[tokio::test]
    async fn echo_provider_quotes_last_user_message() {
        let provider = MockModelProvider::new();
        let response = provider
            .complete(&request_with_user("merhaba dünya"))
            .await
            .unwrap();
        assert_eq!(response.content, "MOCK: merhaba dünya");
        assert_eq!(response.stop_reason, StopReason::Stop);
        assert_eq!(response.usage, MOCK_USAGE);
        assert_eq!(provider.id(), "mock");
    }

    #[tokio::test]
    async fn scripted_responses_pop_in_order_then_echo() {
        let provider = MockModelProvider::scripted(vec![
            CompletionResponse::text("birinci"),
            CompletionResponse::text("ikinci"),
        ]);
        let first = provider.complete(&request_with_user("x")).await.unwrap();
        let second = provider.complete(&request_with_user("x")).await.unwrap();
        let third = provider
            .complete(&request_with_user("üçüncü çağrı"))
            .await
            .unwrap();
        assert_eq!(first.content, "birinci");
        assert_eq!(second.content, "ikinci");
        assert_eq!(third.content, "MOCK: üçüncü çağrı");
    }

    #[tokio::test]
    async fn stream_emits_start_delta_finish() {
        let provider = MockModelProvider::new();
        let mut stream = provider.stream(&request_with_user("akış")).await.unwrap();
        let mut deltas = String::new();
        let mut finished = false;
        while let Some(event) = stream.next().await {
            match event.unwrap() {
                StreamEvent::Start { model } => assert_eq!(model.as_deref(), Some("mock")),
                StreamEvent::TextDelta { delta } => deltas.push_str(&delta),
                StreamEvent::Finish { stop_reason, .. } => {
                    assert_eq!(stop_reason, StopReason::Stop);
                    finished = true;
                }
                _ => {}
            }
        }
        assert_eq!(deltas, "MOCK: akış");
        assert!(finished);
    }

    #[tokio::test]
    async fn echo_tool_round_trips_arguments() {
        let tool = MockTool::echo();
        let call = hermes_core::ToolCall::new("c1", "echo", r#"{"text":"selam"}"#);
        let output = tool
            .call(&call, &hermes_core::ToolExecContext::default())
            .await
            .unwrap();
        assert_eq!(output, ToolOutput::ok_text(r#"echo: {"text":"selam"}"#));

        let fixed = MockTool::named("sabit", "sabit çıktılı").with_output("hazır");
        let call = hermes_core::ToolCall::new("c2", "sabit", "{}");
        let output = fixed
            .call(&call, &hermes_core::ToolExecContext::default())
            .await
            .unwrap();
        assert_eq!(output, ToolOutput::ok_text("hazır"));
    }

    #[tokio::test]
    async fn fault_provider_immediate_failure_carries_class_then_echoes() {
        let provider = FaultProvider::new(
            "5xx hedefi",
            vec![FaultStep::ImmediateFailure {
                class: FailureClass::Server,
                message: "sunucu hatası: 500".to_owned(),
            }],
        );
        let error = provider
            .complete(&request_with_user("x"))
            .await
            .unwrap_err();
        let classified = error
            .downcast_ref::<hermes_providers::ClassifiedFailure>()
            .unwrap();
        assert!(matches!(classified.class, FailureClass::Server));
        assert_eq!(provider.call_count(), 1);

        // Script tükenince yankı (MockModelProvider kuralı).
        let recovered = provider
            .complete(&request_with_user("ikinci"))
            .await
            .unwrap();
        assert_eq!(recovered.content, "MOCK: ikinci");
    }

    #[tokio::test]
    async fn fault_provider_partial_stream_yields_deltas_then_error_item() {
        let provider = FaultProvider::new(
            "yarı-yanıt hedefi",
            vec![FaultStep::PartialStream { deltas: 2 }],
        );
        let mut stream = provider.stream(&request_with_user("x")).await.unwrap();
        let mut deltas = 0usize;
        let mut saw_error = false;
        while let Some(item) = stream.next().await {
            match item {
                Ok(StreamEvent::TextDelta { .. }) => deltas += 1,
                Ok(_) => {}
                Err(_) => {
                    saw_error = true;
                    break;
                }
            }
        }
        assert_eq!(deltas, 2, "hata öncesi delta sayısı");
        assert!(saw_error, "hata öğesi bekleniyordu");
        assert_eq!(provider.call_count(), 1);
    }

    #[tokio::test]
    async fn deadline_provider_maps_elapsed_budget_to_timeout_class() {
        // İçteki hedef 5 sn asılı kalır; 80 ms bütçe düşürür bekleyen
        // future'ı (test 5 sn BEKLEMEZ — select/drop semantiği).
        let inner = Arc::new(FaultProvider::new(
            "asılı hedef",
            vec![FaultStep::Hold { hold_ms: 5_000 }],
        ));
        let deadline = DeadlineProvider::new("bütçeli hedef", inner, Duration::from_millis(80));
        let error = deadline
            .complete(&request_with_user("x"))
            .await
            .unwrap_err();
        let classified = error
            .downcast_ref::<hermes_providers::ClassifiedFailure>()
            .unwrap();
        assert!(matches!(classified.class, FailureClass::Timeout));
        assert!(classified.message.contains("zaman aşımı"));
    }
}
