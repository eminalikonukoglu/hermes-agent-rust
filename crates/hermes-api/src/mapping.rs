//! OpenAI wire şeması ⇄ `hermes-core` sözleşme tipleri dönüşümleri.
//!
//! Tek yönlü iki köprü vardır:
//!
//! - İstek yönü: [`to_core_request`] — OpenAI JSON gövdesini çekirdek
//!   [`CompletionRequest`]'e çevirir; anlamsal doğrulama hataları
//!   [`ApiError::bad_request`] olarak çıkar (400).
//! - Yanıt yönü: [`chat_completion_response`] ve [`SseChunker`] — çekirdek
//!   [`CompletionResponse`]/[`StreamEvent`] akışını OpenAI JSON/SSE'ye çevirir.
//!
//! İsim standarı ADR 0005'tir: çekirdek tipler (`CompletionRequest`,
//! `StreamEvent`, …) tek gerçektir; buradaki wire tipleri görünüm katmanıdır.

use hermes_core::{
    CompletionRequest, CompletionResponse, ContentBlock, Role, StopReason, StreamEvent, ToolCall,
    ToolSpec, Usage,
};

use crate::error::ApiError;
use crate::wire::{
    ChatChoice, ChatChunk, ChatChunkChoice, ChatChunkToolCall, ChatCompletionResponse, ChatDelta,
    ChatFunctionCallDelta, ChatFunctionCallOut, ChatRequestMessage, ChatRequestToolCall,
    ChatResponseMessage, ChatResponseToolCall, ChatTool, ChatUsage,
};

/// [`StopReason`] → OpenAI `finish_reason` yazımı.
#[must_use]
pub const fn finish_reason(reason: StopReason) -> &'static str {
    match reason {
        StopReason::Stop => "stop",
        StopReason::ToolCalls => "tool_calls",
        StopReason::Length => "length",
        StopReason::ContentFilter => "content_filter",
    }
}

/// Çekirdek [`Usage`] → OpenAI üçlüsü. `input_tokens` tüm prompt'u,
/// `output_tokens` tüm üretimi sayar (cache/reasoning kırılımı dahil); toplam
/// çift sayım yapmaz (core sözleşmesi).
#[must_use]
pub const fn usage_to_wire(usage: Usage) -> ChatUsage {
    ChatUsage {
        prompt_tokens: usage.input_tokens,
        completion_tokens: usage.output_tokens,
        total_tokens: usage.total(),
    }
}

/// Wire rol yazısını çekirdek [`Role`]'e çözer.
///
/// # Hatalar
/// Bilinmeyen rol yazısı → [`ApiError::bad_request`].
pub fn parse_role(role: &str) -> Result<Role, ApiError> {
    match role {
        "system" => Ok(Role::System),
        "developer" => Ok(Role::Developer),
        "user" => Ok(Role::User),
        "assistant" => Ok(Role::Assistant),
        "tool" => Ok(Role::Tool),
        other => Err(ApiError::bad_request(format!(
            "bilinmeyen message role: `{other}`"
        ))),
    }
}

/// OpenAI `content` değerini (string veya content-part dizisi) çekirdek
/// [`ContentBlock`] listesine çevirir.
///
/// # Hatalar
/// Desteklenmeyen part tipi / dict content → [`ApiError::bad_request`]
/// (v0 görsel/ses part'ları kapsam dışıdır).
pub fn parse_content(content: Option<&serde_json::Value>) -> Result<Vec<ContentBlock>, ApiError> {
    let Some(value) = content else {
        return Ok(Vec::new());
    };
    match value {
        serde_json::Value::String(text) => Ok(vec![ContentBlock::text(text.clone())]),
        serde_json::Value::Array(parts) => {
            let mut blocks = Vec::with_capacity(parts.len());
            for part in parts {
                let Some(obj) = part.as_object() else {
                    return Err(ApiError::bad_request(
                        "content part dizi elemanları obje olmalı",
                    ));
                };
                if obj.get("type").and_then(serde_json::Value::as_str) == Some("text") {
                    match obj.get("text").and_then(serde_json::Value::as_str) {
                        Some(text) => blocks.push(ContentBlock::text(text.to_string())),
                        None => {
                            return Err(ApiError::bad_request(
                                "text content part'ında `text` alanı string olmalı",
                            ));
                        }
                    }
                } else {
                    return Err(ApiError::bad_request(
                        "desteklenmeyen content part tipi (v0: yalnız `text`)",
                    ));
                }
            }
            Ok(blocks)
        }
        _ => Err(ApiError::bad_request(
            "`content` string veya content-part dizisi olmalı",
        )),
    }
}

/// Replay tool çağrısını çekirdek [`ToolCall`]'a çevirir.
///
/// # Hatalar
/// `type` alanı `"function"` dışında → [`ApiError::bad_request`].
pub fn parse_tool_call(call: &ChatRequestToolCall) -> Result<ToolCall, ApiError> {
    if let Some(kind) = &call.kind {
        if kind != "function" {
            return Err(ApiError::bad_request(format!(
                "desteklenmeyen tool_call tipi: `{kind}` (v0: yalnız `function`)"
            )));
        }
    }
    Ok(ToolCall {
        id: call.id.clone().unwrap_or_default(),
        name: call.function.name.clone(),
        arguments: call.function.arguments.clone().unwrap_or_default(),
    })
}

/// Wire tool tanımını çekirdek [`ToolSpec`]'e çevirir.
///
/// # Hatalar
/// `type != "function"` veya `parameters` dizi-obje değil → [`ApiError::bad_request`].
pub fn parse_tool_spec(tool: &ChatTool) -> Result<ToolSpec, ApiError> {
    if tool.kind != "function" {
        return Err(ApiError::bad_request(format!(
            "desteklenmeyen tool tipi: `{}` (v0: yalnız `function`)",
            tool.kind
        )));
    }
    let parameters = match &tool.function.parameters {
        None | Some(serde_json::Value::Null) => serde_json::json!({}),
        Some(value) if value.is_object() => value.clone(),
        Some(_) => return Err(ApiError::bad_request("`parameters` bir JSON objesi olmalı")),
    };
    Ok(ToolSpec {
        name: tool.function.name.clone(),
        description: tool.function.description.clone().unwrap_or_default(),
        parameters,
    })
}

/// Tek wire mesajını çekirdek [`hermes_core::Message`]'e çevirir.
///
/// # Hatalar
/// Bilinmeyen rol / content biçimi / tool çağrısı → [`ApiError::bad_request`].
pub fn parse_message(message: &ChatRequestMessage) -> Result<hermes_core::Message, ApiError> {
    let role = parse_role(&message.role)?;
    let content = parse_content(message.content.as_ref())?;
    let tool_calls = match &message.tool_calls {
        None => None,
        Some(calls) => {
            let mut parsed = Vec::with_capacity(calls.len());
            for call in calls {
                parsed.push(parse_tool_call(call)?);
            }
            Some(parsed)
        }
    };
    let core = hermes_core::Message {
        role,
        content,
        tool_calls,
        tool_call_id: message.tool_call_id.clone(),
        name: message.name.clone(),
        id: None,
    };
    // `role: "tool"` satırları tool_call_id zorunluluğuyla anlam kazanır.
    if role == Role::Tool && core.tool_call_id.is_none() {
        return Err(ApiError::bad_request(
            "`role: \"tool\"` mesajı `tool_call_id` alanı zorunludur",
        ));
    }
    Ok(core)
}

/// OpenAI istek gövdesini çekirdek [`CompletionRequest`]'e çevirir.
///
/// # Hatalar
/// Boş model / boş messages / mesaj-level doğrulama hataları →
/// [`ApiError::bad_request`] (HTTP 400).
pub fn to_core_request(
    request: &crate::wire::ChatCompletionRequest,
) -> Result<CompletionRequest, ApiError> {
    if request.model.trim().is_empty() {
        return Err(ApiError::bad_request("`model` alanı zorunludur"));
    }
    if request.messages.is_empty() {
        return Err(ApiError::bad_request(
            "`messages` en az bir mesaj içermelidir",
        ));
    }
    let mut messages = Vec::with_capacity(request.messages.len());
    for message in &request.messages {
        messages.push(parse_message(message)?);
    }
    let mut tools = Vec::with_capacity(request.tools.len());
    for tool in &request.tools {
        tools.push(parse_tool_spec(tool)?);
    }
    Ok(CompletionRequest {
        model: request.model.clone(),
        messages,
        tools,
        temperature: request.temperature,
        max_output_tokens: request.max_tokens,
        response_schema: None,
        trace_id: None,
    })
}

/// Çekirdek [`CompletionResponse`] → OpenAI non-stream yanıt gövdesi.
#[must_use]
pub fn chat_completion_response(
    response: CompletionResponse,
    request_model: &str,
    id: impl Into<String>,
    created: u64,
) -> ChatCompletionResponse {
    let model = response.model.unwrap_or_else(|| request_model.to_string());
    // OpenAI uyumu: salt tool-call turlarında `content` null'dur.
    let content = if response.tool_calls.is_empty() {
        Some(response.content)
    } else {
        None
    };
    let tool_calls = (!response.tool_calls.is_empty()).then(|| {
        response
            .tool_calls
            .iter()
            .map(|call| ChatResponseToolCall {
                id: call.id.clone(),
                kind: "function",
                function: ChatFunctionCallOut {
                    name: call.name.clone(),
                    arguments: call.arguments.clone(),
                },
            })
            .collect::<Vec<_>>()
    });
    ChatCompletionResponse {
        id: id.into(),
        object: "chat.completion",
        created,
        model,
        choices: vec![ChatChoice {
            index: 0,
            message: ChatResponseMessage {
                role: "assistant",
                content,
                tool_calls,
            },
            finish_reason: finish_reason(response.stop_reason).to_string(),
        }],
        usage: usage_to_wire(response.usage),
    }
}

/// Akış çerçevesi üreteci: çekirdek [`StreamEvent`] → OpenAI chunk.
///
/// Bir isteğin tüm chunk'ları aynı `id`/`created`'ı taşır; `model`, Start
/// olayı sunucudan gerçek model bildirirse güncellenir (alias teşhisi).
#[derive(Debug, Clone)]
pub struct SseChunker {
    id: String,
    model: String,
    created: u64,
}

impl SseChunker {
    /// İstek başına üretici kurar.
    #[must_use]
    pub fn new(id: impl Into<String>, model: impl Into<String>, created: u64) -> Self {
        Self {
            id: id.into(),
            model: model.into(),
            created,
        }
    }

    /// Event'i OpenAI chunk'ına çevirir; taşınacak içerik yoksa `None`.
    pub fn chunk_for(&mut self, event: &StreamEvent) -> Option<ChatChunk> {
        match event {
            StreamEvent::Start { model } => {
                if let Some(server_model) = model {
                    self.model = server_model.clone();
                }
                Some(self.chunk(
                    ChatDelta {
                        role: Some("assistant"),
                        content: Some(String::new()),
                        ..ChatDelta::default()
                    },
                    None,
                    None,
                ))
            }
            StreamEvent::TextDelta { delta } => Some(self.chunk(
                ChatDelta {
                    content: Some(delta.clone()),
                    ..ChatDelta::default()
                },
                None,
                None,
            )),
            StreamEvent::ReasoningDelta { delta } => Some(self.chunk(
                ChatDelta {
                    reasoning_content: Some(delta.clone()),
                    ..ChatDelta::default()
                },
                None,
                None,
            )),
            StreamEvent::ToolCallDelta {
                index,
                id,
                name,
                arguments_fragment,
            } => {
                let function = ChatFunctionCallDelta {
                    name: name.clone(),
                    arguments: arguments_fragment.clone(),
                };
                let has_function = function.name.is_some() || function.arguments.is_some();
                let call = ChatChunkToolCall {
                    index: *index,
                    id: id.clone(),
                    kind: (id.is_some() || name.is_some()).then_some("function"),
                    function: has_function.then_some(function),
                };
                Some(self.chunk(
                    ChatDelta {
                        tool_calls: Some(vec![call]),
                        ..ChatDelta::default()
                    },
                    None,
                    None,
                ))
            }
            StreamEvent::Finish { stop_reason, usage } => Some(self.chunk(
                ChatDelta::default(),
                Some(finish_reason(*stop_reason).to_string()),
                Some(usage_to_wire(*usage)),
            )),
        }
    }

    fn chunk(
        &self,
        delta: ChatDelta,
        finish_reason: Option<String>,
        usage: Option<ChatUsage>,
    ) -> ChatChunk {
        ChatChunk {
            id: self.id.clone(),
            object: "chat.completion.chunk",
            created: self.created,
            model: self.model.clone(),
            choices: vec![ChatChunkChoice {
                index: 0,
                delta,
                finish_reason,
            }],
            usage,
        }
    }
}

/// Chunk'i SSE `data:` çerçevesine yazar (`data: {…}\n\n`).
///
/// Serileleme pratikte hatasızdır (alanlar string/sayı); hata olursa çerçeve
/// üretilmez ve `None` döner.
#[must_use]
pub fn sse_chunk_frame(chunk: &ChatChunk) -> Option<String> {
    serde_json::to_string(chunk)
        .ok()
        .map(|json| format!("data: {json}\n\n"))
}

/// SSE terminal çerçevesi: OpenAI istemcileri akışı bununla kapatır.
#[must_use]
pub fn sse_done_frame() -> String {
    "data: [DONE]\n\n".to_string()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use crate::wire::ChatCompletionRequest;

    fn request_from_json(value: serde_json::Value) -> ChatCompletionRequest {
        serde_json::from_value(value).unwrap()
    }

    #[test]
    fn to_core_request_maps_full_schema() {
        let wire = request_from_json(serde_json::json!({
            "model": "gpt-4o-mini",
            "messages": [
                {"role": "system", "content": "kısa cevap ver"},
                {"role": "user", "content": [{"type": "text", "text": "selam"}]},
                {"role": "assistant", "content": "", "tool_calls": [
                    {"id": "call-1", "type": "function",
                     "function": {"name": "read_file", "arguments": "{\"path\":\"a.txt\"}"}}
                ]},
                {"role": "tool", "tool_call_id": "call-1", "content": "içerik"}
            ],
            "tools": [{"type": "function", "function": {
                "name": "read_file", "description": "dosya okur", "parameters": {"type": "object"}
            }}],
            "stream": true, "max_tokens": 128, "temperature": 0.3
        }));
        let core = to_core_request(&wire).unwrap();
        assert_eq!(core.model, "gpt-4o-mini");
        assert_eq!(core.messages.len(), 4);
        assert_eq!(core.messages[0].role, Role::System);
        assert_eq!(core.messages[1].text(), "selam");
        let calls = core.messages[2].tool_calls().unwrap();
        assert_eq!(calls[0].id, "call-1");
        assert_eq!(calls[0].name, "read_file");
        assert_eq!(calls[0].arguments, r#"{"path":"a.txt"}"#);
        assert_eq!(core.messages[3].role, Role::Tool);
        assert_eq!(core.messages[3].tool_call_id.as_deref(), Some("call-1"));
        assert_eq!(core.tools.len(), 1);
        assert_eq!(core.tools[0].name, "read_file");
        assert_eq!(
            core.tools[0].parameters,
            serde_json::json!({"type": "object"})
        );
        assert_eq!(core.max_output_tokens, Some(128));
        assert_eq!(core.temperature, Some(0.3));
    }

    #[test]
    fn to_core_request_rejects_invalid_shapes() {
        for bad in [
            serde_json::json!({"model": "  ", "messages": [{"role": "user", "content": "x"}]}),
            serde_json::json!({"model": "m", "messages": []}),
            serde_json::json!({"model": "m", "messages": [{"role": "robot", "content": "x"}]}),
            serde_json::json!({"model": "m", "messages": [{"role": "user", "content": 3}]}),
            serde_json::json!({"model": "m", "messages": [
                {"role": "user", "content": [{"type": "image_url", "image_url": {}}]}
            ]}),
            serde_json::json!({"model": "m", "messages": [
                {"role": "assistant", "content": "", "tool_calls": [
                    {"type": "code_interpreter", "function": {"name": "f", "arguments": ""}}
                ]}
            ]}),
            serde_json::json!({"model": "m", "messages": [{"role": "user", "content": "x"}],
                "tools": [{"type": "web_search", "function": {"name": "f", "parameters": {}}}]}),
            serde_json::json!({"model": "m", "messages": [{"role": "user", "content": "x"}],
                "tools": [{"type": "function", "function": {"name": "f", "parameters": [1]}}]}),
            serde_json::json!({"model": "m", "messages": [{"role": "tool", "content": "x"}]}),
        ] {
            let wire = request_from_json(bad);
            assert!(to_core_request(&wire).is_err(), "reddedilmeliydi: {wire:?}");
        }
    }

    #[test]
    fn to_core_request_defaults_optional_tool_parameters_to_object() {
        let wire = request_from_json(serde_json::json!({
            "model": "m",
            "messages": [{"role": "user", "content": "x"}],
            "tools": [{"type": "function", "function": {"name": "ping"}}]
        }));
        let core = to_core_request(&wire).unwrap();
        assert_eq!(core.tools[0].parameters, serde_json::json!({}));
        assert_eq!(core.tools[0].description, "");
    }

    #[test]
    fn response_mapping_covers_text_and_tool_calls() {
        let text = chat_completion_response(
            CompletionResponse::text("merhaba"),
            "gpt-4o-mini",
            "chatcmpl-1",
            7,
        );
        assert_eq!(text.id, "chatcmpl-1");
        assert_eq!(text.object, "chat.completion");
        assert_eq!(text.model, "gpt-4o-mini");
        assert_eq!(text.choices[0].finish_reason, "stop");
        assert_eq!(text.choices[0].message.content.as_deref(), Some("merhaba"));
        assert!(text.choices[0].message.tool_calls.is_none());
        assert_eq!(text.usage.total_tokens, 0);

        let tool = chat_completion_response(
            CompletionResponse {
                content: String::new(),
                tool_calls: vec![ToolCall::new("call-9", "read_file", r#"{"path":"a"}"#)],
                stop_reason: StopReason::ToolCalls,
                usage: Usage {
                    input_tokens: 11,
                    output_tokens: 5,
                    ..Usage::default()
                },
                model: Some("real-model".to_string()),
            },
            "requested",
            "chatcmpl-2",
            8,
        );
        assert_eq!(tool.model, "real-model"); // sunucudan gelen kazanır
        assert_eq!(tool.choices[0].finish_reason, "tool_calls");
        assert_eq!(tool.choices[0].message.content, None);
        let calls = tool.choices[0].message.tool_calls.as_ref().unwrap();
        assert_eq!(calls[0].id, "call-9");
        assert_eq!(calls[0].function.arguments, r#"{"path":"a"}"#);
        assert_eq!(tool.usage.prompt_tokens, 11);
        assert_eq!(tool.usage.completion_tokens, 5);
        assert_eq!(tool.usage.total_tokens, 16);
    }

    #[test]
    fn chunker_emits_openai_shaped_chunks() {
        let mut chunker = SseChunker::new("chatcmpl-s", "req-model", 42);
        let first = chunker
            .chunk_for(&StreamEvent::Start {
                model: Some("server-model".to_string()),
            })
            .unwrap();
        assert_eq!(first.model, "server-model");
        assert_eq!(first.object, "chat.completion.chunk");
        assert_eq!(first.choices[0].delta.role, Some("assistant"));

        let text = chunker
            .chunk_for(&StreamEvent::TextDelta {
                delta: "he".to_string(),
            })
            .unwrap();
        assert_eq!(text.choices[0].delta.content.as_deref(), Some("he"));
        assert_eq!(text.id, "chatcmpl-s"); // id çerçeveler arası sabit

        let call = chunker
            .chunk_for(&StreamEvent::ToolCallDelta {
                index: 0,
                id: Some("c1".to_string()),
                name: Some("echo".to_string()),
                arguments_fragment: Some(r#"{"a":"#.to_string()),
            })
            .unwrap();
        let delta_call = &call.choices[0].delta.tool_calls.as_ref().unwrap()[0];
        assert_eq!(delta_call.index, 0);
        assert_eq!(delta_call.id.as_deref(), Some("c1"));
        assert_eq!(delta_call.kind, Some("function"));
        let function = delta_call.function.as_ref().unwrap();
        assert_eq!(function.name.as_deref(), Some("echo"));
        assert_eq!(function.arguments.as_deref(), Some(r#"{"a":"#));

        let continuation = chunker
            .chunk_for(&StreamEvent::ToolCallDelta {
                index: 0,
                id: None,
                name: None,
                arguments_fragment: Some(r#"1}"#.to_string()),
            })
            .unwrap();
        let delta_call = &continuation.choices[0].delta.tool_calls.as_ref().unwrap()[0];
        assert_eq!(delta_call.id, None);
        assert_eq!(delta_call.kind, None);
        assert_eq!(
            delta_call.function.as_ref().unwrap().arguments.as_deref(),
            Some(r#"1}"#)
        );

        let finish = chunker
            .chunk_for(&StreamEvent::Finish {
                stop_reason: StopReason::Stop,
                usage: Usage {
                    input_tokens: 3,
                    output_tokens: 2,
                    ..Usage::default()
                },
            })
            .unwrap();
        assert_eq!(finish.choices[0].finish_reason.as_deref(), Some("stop"));
        assert!(finish.choices[0].delta.content.is_none());
        assert_eq!(finish.usage.as_ref().unwrap().total_tokens, 5);
    }

    #[test]
    fn sse_frames_are_well_formed() {
        let mut chunker = SseChunker::new("id", "m", 1);
        let chunk = chunker
            .chunk_for(&StreamEvent::TextDelta {
                delta: "a".to_string(),
            })
            .unwrap();
        let frame = sse_chunk_frame(&chunk).unwrap();
        assert!(frame.starts_with("data: "));
        assert!(frame.ends_with("\n\n"));
        assert_eq!(frame.matches('\n').count(), 2); // tek satır data + boş satır

        assert_eq!(sse_done_frame(), "data: [DONE]\n\n");
    }
}
