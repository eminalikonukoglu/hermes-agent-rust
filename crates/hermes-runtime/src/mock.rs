//! Offline demolar ve testler için mock provider/tool gerçeklemeleri.
//!
//! [`MockModelProvider`] çekirdek [`hermes_core::ModelProvider`] sözleşmesini
//! uygular: isteğe bakmaksızın senaryodaki yanıtları sırayla döner, senaryo
//! tükenince deterministik bir "yankı" yanıtı verir. `hermes run` bu provider
//! ile tamamen offline çalışır (Gün 7 demosu).

use std::collections::VecDeque;
use std::sync::Mutex;
use std::time::Duration;

use async_trait::async_trait;

use hermes_core::{
    CompletionRequest, CompletionResponse, EventStream, ModelProvider, ProviderCapabilities,
    RiskClass, Role, StopReason, StreamEvent, ToolCategory, ToolDefinition, ToolOutput, Usage,
};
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

    /// Yankı yanıtı: istekteki son kullanıcı mesajını deterministik şablonla
    /// çevirir (mock olduğunu açıkça işaretler).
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
        Ok(next.unwrap_or_else(|| Self::echo_response(request)))
    }

    async fn stream(&self, request: &CompletionRequest) -> anyhow::Result<EventStream> {
        let text = Self::echo_response(request).content;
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
}
