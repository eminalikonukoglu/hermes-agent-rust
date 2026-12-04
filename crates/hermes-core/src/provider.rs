//! Provider-facing contracts: token accounting, completion types, streaming
//! events and the [`ModelProvider`] trait every LLM adapter implements.

use crate::{content::ToolCall, message::Message, tool::ToolSpec};
use async_trait::async_trait;
use futures_core::Stream;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::pin::Pin;

/// Token usage reported for one completion.
///
/// Field semantics follow the OpenAI convention: `input_tokens` counts **all**
/// prompt tokens (cache reads included); `cache_read_tokens` is the subset
/// served from cache and `reasoning_tokens` the subset of `output_tokens`
/// spent on reasoning. Provider adapters normalize to this superset convention
/// (e.g. Anthropic's separately-reported cache token families are folded into
/// `input_tokens`), so [`Usage::total`] never double counts.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(default)]
pub struct Usage {
    /// Prompt tokens billed as input (including cached reads).
    pub input_tokens: u64,
    /// Generated tokens billed as output (including reasoning tokens).
    pub output_tokens: u64,
    /// Subset of `output_tokens` spent on reasoning/thinking.
    pub reasoning_tokens: u64,
    /// Subset of `input_tokens` served from the prompt cache (discounted).
    pub cache_read_tokens: u64,
    /// Prompt tokens written to the prompt cache (premium-priced).
    pub cache_write_tokens: u64,
}

impl Usage {
    /// Total conversation tokens: `input_tokens + output_tokens`.
    #[must_use]
    pub const fn total(&self) -> u64 {
        self.input_tokens + self.output_tokens
    }

    /// Saturating field-wise addition for turn/run aggregation.
    #[must_use]
    pub const fn saturating_add(self, other: Self) -> Self {
        Self {
            input_tokens: self.input_tokens.saturating_add(other.input_tokens),
            output_tokens: self.output_tokens.saturating_add(other.output_tokens),
            reasoning_tokens: self.reasoning_tokens.saturating_add(other.reasoning_tokens),
            cache_read_tokens: self
                .cache_read_tokens
                .saturating_add(other.cache_read_tokens),
            cache_write_tokens: self
                .cache_write_tokens
                .saturating_add(other.cache_write_tokens),
        }
    }
}

/// Why generation stopped, normalized across providers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum StopReason {
    /// Natural end of turn.
    #[default]
    Stop,
    /// The model requested tool calls.
    ToolCalls,
    /// Output hit a token/length limit.
    Length,
    /// Output was cut by a content policy filter.
    ContentFilter,
}

/// A single completion request in the canonical model.
///
/// Built with [`CompletionRequest::new`] plus chainable `with_*` helpers;
/// every unset field falls back to the provider default.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CompletionRequest {
    /// Target model identifier (e.g. `"gpt-…"`, `"claude-…"`).
    pub model: String,
    /// Full conversation payload to send.
    pub messages: Vec<Message>,
    /// Tools offered to the model.
    pub tools: Vec<ToolSpec>,
    /// Sampling temperature; `None` = provider default.
    pub temperature: Option<f32>,
    /// Upper bound on generated tokens.
    pub max_output_tokens: Option<u32>,
    /// Structured-output JSON Schema, when typed responses are wanted.
    pub response_schema: Option<Value>,
    /// Correlation id propagated into provider logs/tracing.
    pub trace_id: Option<String>,
}

impl CompletionRequest {
    /// Starts a request for the given model and messages; remaining fields
    /// take their defaults.
    #[must_use]
    pub fn new(model: impl Into<String>, messages: Vec<Message>) -> Self {
        Self {
            model: model.into(),
            messages,
            ..Self::default()
        }
    }

    /// Offers tools to the model.
    #[must_use]
    pub fn with_tools(mut self, tools: Vec<ToolSpec>) -> Self {
        self.tools = tools;
        self
    }

    /// Sets the sampling temperature.
    #[must_use]
    pub const fn with_temperature(mut self, temperature: f32) -> Self {
        self.temperature = Some(temperature);
        self
    }

    /// Sets the output token ceiling.
    #[must_use]
    pub const fn with_max_output_tokens(mut self, max_output_tokens: u32) -> Self {
        self.max_output_tokens = Some(max_output_tokens);
        self
    }

    /// Requests schema-constrained structured output.
    #[must_use]
    pub fn with_response_schema(mut self, schema: Value) -> Self {
        self.response_schema = Some(schema);
        self
    }

    /// Sets the tracing/correlation id.
    #[must_use]
    pub fn with_trace_id(mut self, trace_id: impl Into<String>) -> Self {
        self.trace_id = Some(trace_id.into());
        self
    }
}

/// Normalized completion response (base-hermes `NormalizedResponse` parity).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CompletionResponse {
    /// Assistant text content (empty for pure tool-call turns).
    pub content: String,
    /// Tool calls requested by the model, in provider order.
    pub tool_calls: Vec<ToolCall>,
    /// Why generation stopped.
    pub stop_reason: StopReason,
    /// Token accounting reported by the provider.
    pub usage: Usage,
    /// Server-side model id actually serving the request (alias diagnostics).
    pub model: Option<String>,
}

impl CompletionResponse {
    /// Text-only response with [`StopReason::Stop`].
    #[must_use]
    pub fn text(text: impl Into<String>) -> Self {
        Self {
            content: text.into(),
            stop_reason: StopReason::Stop,
            ..Self::default()
        }
    }

    /// Tool-call-only response with [`StopReason::ToolCalls`].
    #[must_use]
    pub fn from_tool_calls(calls: Vec<ToolCall>) -> Self {
        Self {
            tool_calls: calls,
            stop_reason: StopReason::ToolCalls,
            ..Self::default()
        }
    }
}

/// One normalized provider streaming event; adapters translate their wire
/// protocol into exactly this vocabulary.
#[derive(Debug, Clone, PartialEq)]
pub enum StreamEvent {
    /// Stream opened; `model` carries the server-side model id when known.
    Start {
        /// Server-side model id, when the provider reveals it.
        model: Option<String>,
    },
    /// Assembled text delta (UTF-8 safe).
    TextDelta {
        /// The text fragment.
        delta: String,
    },
    /// Reasoning/thinking delta; UIs render it separately from text.
    ReasoningDelta {
        /// The reasoning fragment.
        delta: String,
    },
    /// Tool-call fragment; fragments sharing `index` concatenate into one
    /// [`ToolCall`] (first `id`/`name` wins, argument fragments append).
    ToolCallDelta {
        /// Tool-call position within the response.
        index: usize,
        /// Canonical protocol id, when revealed.
        id: Option<String>,
        /// Tool name, when revealed.
        name: Option<String>,
        /// JSON argument text fragment.
        arguments_fragment: Option<String>,
    },
    /// Stream finished with the final stop reason and total usage.
    Finish {
        /// Final stop reason.
        stop_reason: StopReason,
        /// Total usage for the call (empty when the provider reports none).
        usage: Usage,
    },
}

/// Boxed normalized event stream returned by [`ModelProvider::stream`].
pub type EventStream = Pin<Box<dyn Stream<Item = anyhow::Result<StreamEvent>> + Send>>;

/// Static capability declaration of a provider adapter (hot path, no I/O).
/// Model-specific refinements ride along with the live model catalog.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ProviderCapabilities {
    /// Tool/function calling is supported.
    pub tool_calling: bool,
    /// Several tool calls may be requested in one response.
    pub parallel_tool_calls: bool,
    /// Tool-call deltas can arrive while streaming (argument fragments).
    pub streaming_tool_calls: bool,
    /// User-message image acceptance.
    pub vision: bool,
    /// User-message audio acceptance.
    pub audio_input: bool,
    /// JSON-schema constrained structured output is accepted.
    pub structured_output: bool,
    /// Prompt caching is supported.
    pub prompt_caching: bool,
    /// Largest advertised context window in tokens, when known.
    pub max_context_tokens: Option<u32>,
}

/// The driver-independent face of one LLM provider.
///
/// Implementors (adapter crates) only translate wire format and speak HTTP;
/// retry, fallback, health measurement and secret resolution live in the
/// router/registry layer (base-hermes separation: "transport owns the data
/// path, NOT retries"). Object-safe (`async_trait`), usable as
/// `Arc<dyn ModelProvider>`.
#[async_trait]
pub trait ModelProvider: Send + Sync {
    /// Registry identifier of the provider (`"openai"`, `"anthropic"`, …).
    fn id(&self) -> &str;

    /// Static capability declaration (no I/O).
    fn capabilities(&self) -> ProviderCapabilities;

    /// One-shot completion; always carries `Usage` even without streaming.
    ///
    /// # Errors
    /// Any transport/protocol failure; classification into retry vs failover
    /// happens above this trait.
    async fn complete(&self, request: &CompletionRequest) -> anyhow::Result<CompletionResponse>;

    /// Streaming completion; the returned stream yields normalized
    /// [`StreamEvent`]s and ends with exactly one `Finish`.
    ///
    /// # Errors
    /// Failure to open the stream; failures after the first event flow
    /// through the stream items themselves.
    async fn stream(&self, request: &CompletionRequest) -> anyhow::Result<EventStream>;
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use crate::{role::Role, tool::ToolDefinition};

    #[test]
    fn usage_total_counts_input_and_output_once() {
        let usage = Usage {
            input_tokens: 100,
            output_tokens: 40,
            reasoning_tokens: 10,
            cache_read_tokens: 20,
            cache_write_tokens: 5,
        };
        assert_eq!(usage.total(), 140);
    }

    #[test]
    fn usage_aggregation_is_saturating() {
        let a = Usage {
            input_tokens: u64::MAX,
            ..Usage::default()
        };
        let b = Usage {
            output_tokens: 3,
            ..Usage::default()
        };
        let sum = a.saturating_add(b);
        assert_eq!(sum.input_tokens, u64::MAX);
        assert_eq!(sum.output_tokens, 3);
    }

    #[test]
    fn usage_deserializes_missing_fields_as_zero() {
        let usage: Usage = serde_json::from_str(r#"{"input_tokens": 7}"#).unwrap();
        assert_eq!(usage.input_tokens, 7);
        assert_eq!(usage.total(), 7);
        assert_eq!(usage.cache_read_tokens, 0);
    }

    #[test]
    fn stop_reason_serde_uses_snake_case() {
        let pairs = [
            (StopReason::Stop, "\"stop\""),
            (StopReason::ToolCalls, "\"tool_calls\""),
            (StopReason::Length, "\"length\""),
            (StopReason::ContentFilter, "\"content_filter\""),
        ];
        for (reason, wire) in pairs {
            assert_eq!(serde_json::to_string(&reason).unwrap(), wire);
            assert_eq!(serde_json::from_str::<StopReason>(wire).unwrap(), reason);
        }
    }

    #[test]
    fn completion_request_builder_defaults() {
        let request = CompletionRequest::new("test-model", vec![Message::user("hi")])
            .with_tools(vec![
                ToolDefinition::new("t", "d", serde_json::json!({}))
                    .unwrap()
                    .spec(),
            ])
            .with_temperature(0.2)
            .with_max_output_tokens(256)
            .with_response_schema(serde_json::json!({"type": "object"}))
            .with_trace_id("trace-1");

        assert_eq!(request.model, "test-model");
        assert_eq!(request.messages.len(), 1);
        assert_eq!(request.messages[0].role, Role::User);
        assert_eq!(request.tools.len(), 1);
        assert_eq!(request.temperature, Some(0.2));
        assert_eq!(request.max_output_tokens, Some(256));
        assert!(request.response_schema.is_some());
        assert_eq!(request.trace_id.as_deref(), Some("trace-1"));

        let bare = CompletionRequest::default();
        assert!(bare.messages.is_empty());
        assert!(bare.tools.is_empty());
        assert!(bare.temperature.is_none());
    }

    #[test]
    fn completion_response_constructors_set_stop_reason() {
        let text = CompletionResponse::text("done");
        assert_eq!(text.stop_reason, StopReason::Stop);
        assert_eq!(text.content, "done");

        let calls = CompletionResponse::from_tool_calls(vec![ToolCall::new("c1", "echo", "{}")]);
        assert_eq!(calls.stop_reason, StopReason::ToolCalls);
        assert_eq!(calls.tool_calls.len(), 1);
        assert!(calls.content.is_empty());
    }

    #[test]
    fn stream_events_cover_a_full_stream_shape() {
        let events = vec![
            StreamEvent::Start {
                model: Some("gpt-test".into()),
            },
            StreamEvent::TextDelta { delta: "he".into() },
            StreamEvent::ReasoningDelta {
                delta: "thinking".into(),
            },
            StreamEvent::ToolCallDelta {
                index: 0,
                id: Some("c1".into()),
                name: Some("echo".into()),
                arguments_fragment: Some(r#"{"a":"#.into()),
            },
            StreamEvent::ToolCallDelta {
                index: 0,
                id: None,
                name: None,
                arguments_fragment: Some(r#"1}""#.into()),
            },
            StreamEvent::Finish {
                stop_reason: StopReason::Stop,
                usage: Usage {
                    input_tokens: 3,
                    output_tokens: 4,
                    ..Usage::default()
                },
            },
        ];
        // Shape-only assertion: constructing, cloning and comparing is legal.
        assert_eq!(events.clone(), events);
        assert_eq!(events.len(), 6);
    }
}
