//! Wire dönüşümü: canonical istek/yanıt tipleri ⇄ Anthropic Messages API JSON.
//!
//! Anthropic wire'ının OpenAI'dan farklı yönleri (docs/04 §1.1 #2):
//! - `system` ayrı üst-alan; mesaj dizisinde rol yalnızca `user`/`assistant`.
//! - İçerik bloklar dizide taşınır (`text`/`tool_use`/`tool_result`).
//! - `max_tokens` **zorunlu** alandır; istekte yoksa [`DEFAULT_MAX_OUTPUT_TOKENS`]
//!   yazılır.
//! - Assistant `tool_use.input` JSON **nesnesidir** (metin değil); core'un
//!   ham-metin `ToolCall.arguments` kuralı tele giderken nesneye çözülür.
//! - Tool sonucu, assistant `tool_use`'un hemen ardından `role:"user"`
//!   mesajında `tool_result` bloğu olarak döner; art arda tool mesajları tek
//!   user mesajında birleştirilir (API alternasyon kuralı).
//! - Auth `x-api-key` başlığıyla yapılır (`Authorization: Bearer` DEĞİL).

use hermes_core::{
    CompletionRequest, CompletionResponse, ContentBlock, Message, Role, StopReason, ToolCall, Usage,
};
use serde_json::{Value, json};
use tracing::warn;

use hermes_provider_compatible::error::ProviderError;
use hermes_provider_compatible::wire::arguments_to_raw;

/// İstekte gönderilen `anthropic-version` başlık değeri (Messages API sürümü).
pub const ANTHROPIC_VERSION: &str = "2023-06-01";

/// Anthropic'in zorunlu kıldığı `max_tokens` için varsayılan: istekte
/// `max_output_tokens` verilmediğinde bu üst sınır yazılır.
pub const DEFAULT_MAX_OUTPUT_TOKENS: u32 = 4096;

/// Structured output'ın Anthropic'te beta `output_format` alanı taşıdığı ve
/// P0'da kapalı tutulduğu mesajı.
const STRUCTURED_OUTPUT_SKIPPED: &str =
    "response_schema Anthropic wire'ında P0'da tele çevrilmiyor; alan atlandı";

/// [`CompletionRequest`]'i Anthropic Messages istek gövdesine çevirir.
///
/// Dönüşüm kuralları:
/// - System/Developer mesajları `system` üst-alanına birleştirilir (`\n\n`
///   birleşimi); mesaj dizisine yazılmaz.
/// - `max_tokens` her zaman yazılır (zorunlu alan; yoksa varsayılan).
/// - `tools` boşsa alan hiç yazılmaz; her tool `input_schema` adıyla gider.
/// - Art arda `Role::Tool` mesajları tek `user` mesajında birleştirilir.
/// - `response_schema` P0'da tele çevrilmez: uyarıyla atlanır (yetenek
///   beyanı `structured_output: false` ile hizalı).
/// - `trace_id` tele yazılmaz (correlation bizim tarafımızda çözülür).
#[must_use]
pub fn build_request_body(request: &CompletionRequest, stream: bool) -> Value {
    let mut body = json!({
        "model": request.model,
        "max_tokens": request.max_output_tokens.unwrap_or(DEFAULT_MAX_OUTPUT_TOKENS),
        "messages": build_messages(&request.messages),
    });

    if let Some(system) = build_system_text(&request.messages) {
        body["system"] = json!(system);
    }

    if !request.tools.is_empty() {
        body["tools"] = json!(
            request
                .tools
                .iter()
                .map(|tool| json!({
                    "name": tool.name,
                    "description": tool.description,
                    "input_schema": tool.parameters,
                }))
                .collect::<Vec<_>>()
        );
    }

    if let Some(temperature) = request.temperature {
        // f32 en-kısa gösterimiyle tele yazılır (compatible wire paritesi:
        // doğrudan f64 genişletmesi 0.3 için gürültü üretir).
        if let Ok(temperature_f64) = temperature.to_string().parse::<f64>() {
            body["temperature"] = json!(temperature_f64);
        }
    }

    if stream {
        body["stream"] = json!(true);
    }

    if request.response_schema.is_some() {
        warn!(STRUCTURED_OUTPUT_SKIPPED);
    }

    body
}

/// System/Developer mesajlarının metinlerini `\n\n` ile birleştirir;
/// hiçbiri yoksa `None` (system alanı tele hiç yazılmaz).
#[must_use]
pub fn build_system_text(messages: &[Message]) -> Option<String> {
    let parts: Vec<String> = messages
        .iter()
        .filter(|message| matches!(message.role, Role::System | Role::Developer))
        .map(Message::text)
        .filter(|text| !text.is_empty())
        .collect();
    if parts.is_empty() {
        None
    } else {
        Some(parts.join("\n\n"))
    }
}

/// Canonical mesaj dizisini Anthropic `messages` dizisine çevirir.
///
/// Art arda `Role::Tool` mesajları tek `user` mesajında birden çok
/// `tool_result` bloğu olarak birleşir (Anthropic alternasyon kuralı);
/// araya giren düz user mesajı birleşimi bozar ve yeni mesaj açar.
#[must_use]
pub fn build_messages(messages: &[Message]) -> Vec<Value> {
    let mut wire_messages: Vec<Value> = Vec::new();
    let mut last_was_tool_merge = false;

    for message in messages {
        match message.role {
            Role::System | Role::Developer => continue, // system üst-alanına gitti
            Role::User => {
                wire_messages.push(json!({
                    "role": "user",
                    "content": user_content(message),
                }));
                last_was_tool_merge = false;
            }
            Role::Assistant => {
                wire_messages.push(json!({
                    "role": "assistant",
                    "content": assistant_content(message),
                }));
                last_was_tool_merge = false;
            }
            Role::Tool => {
                let block = tool_result_block(message);
                if last_was_tool_merge {
                    // Önceki birleşik tool-result user mesajına ekle.
                    if let Some(content) = wire_messages
                        .last_mut()
                        .and_then(|last| last.get_mut("content"))
                        .and_then(|content| content.as_array_mut())
                    {
                        content.push(block);
                    }
                } else {
                    wire_messages.push(json!({
                        "role": "user",
                        "content": [block],
                    }));
                    last_was_tool_merge = true;
                }
            }
        }
    }

    wire_messages
}

/// User mesajı içeriği: tek metin bloğu → düz string (en geniş uyumluluk);
/// çoklu/metin-dışı bloklar → Anthropic blok dizisi. Ses/Extension blokları
/// uyarıyla atlanır (sessiz yetenek düşürme yok).
fn user_content(message: &Message) -> Value {
    let blocks = content_blocks_to_wire(&message.content);
    if blocks.len() == 1 && blocks[0]["type"] == "text" {
        return blocks[0]["text"].clone();
    }
    if blocks.is_empty() {
        // Anthropic boş content dizisini reddeder; tek boş metin bloğu yaz.
        return json!([{ "type": "text", "text": "" }]);
    }
    json!(blocks)
}

/// Assistant mesajı içeriği: metin blokları + `tool_use` blokları.
/// content boş ve tool çağrısı da yoksa tek boş metin bloğu yazılır.
fn assistant_content(message: &Message) -> Value {
    let mut blocks: Vec<Value> = message
        .content
        .iter()
        .filter_map(|block| match block {
            ContentBlock::Text { text } => Some(json!({ "type": "text", "text": text })),
            ContentBlock::Image { .. }
            | ContentBlock::Audio { .. }
            | ContentBlock::Extension { .. } => {
                warn!("assistant mesajındaki metin-dışı blok Anthropic tele çevrilmiyor; atlandı");
                None
            }
        })
        .collect();

    if let Some(calls) = &message.tool_calls {
        blocks.extend(calls.iter().map(tool_use_block));
    }

    if blocks.is_empty() {
        blocks.push(json!({ "type": "text", "text": "" }));
    }
    json!(blocks)
}

/// `ToolCall` → Anthropic `tool_use` bloğu. `arguments` ham JSON metnidir;
/// tele `input` **nesnesi** olarak yazılır (API zorunluluğu). Geçersiz
/// metin, veri kaybını görünür kılmak için marker nesneye sarılır.
fn tool_use_block(call: &ToolCall) -> Value {
    let input = serde_json::from_str::<Value>(call.arguments.trim())
        .map(|value| {
            if value.is_object() {
                value
            } else {
                json!({ "value": value })
            }
        })
        .unwrap_or_else(|_| {
            warn!(
                call_id = %call.id,
                "tool_use argümanları JSON nesnesine çözülemedi; marker nesne yazıldı"
            );
            json!({ "_hermes_invalid_arguments": call.arguments })
        });
    json!({
        "type": "tool_use",
        "id": call.id,
        "name": call.name,
        "input": input,
    })
}

/// `Role::Tool` mesajı → Anthropic `tool_result` bloğu. `tool_call_id`
/// eksikse boş dizge yazılır (API kayıt tarafında görünürlük için).
fn tool_result_block(message: &Message) -> Value {
    json!({
        "type": "tool_result",
        "tool_use_id": message.tool_call_id.clone().unwrap_or_default(),
        "content": message.text(),
    })
}

/// İçerik bloklarını Anthropic bloklarına çevirir:
/// - text → `{type:"text"}`,
/// - image → `{type:"image", source:{type:"base64"|"url", …}}`,
/// - audio/extension → uyarıyla atlanır (Anthropic ses girdi kabul etmez).
fn content_blocks_to_wire(blocks: &[ContentBlock]) -> Vec<Value> {
    blocks
        .iter()
        .filter_map(|block| match block {
            ContentBlock::Text { text } => Some(json!({ "type": "text", "text": text })),
            ContentBlock::Image { media_type, data } => {
                let source = match data {
                    hermes_core::MediaData::Base64 { data } => json!({
                        "type": "base64",
                        "media_type": media_type,
                        "data": data,
                    }),
                    hermes_core::MediaData::Url { url } => json!({
                        "type": "url",
                        "url": url,
                    }),
                };
                Some(json!({ "type": "image", "source": source }))
            }
            ContentBlock::Audio { .. } | ContentBlock::Extension { .. } => {
                warn!("ses/extension içerik bloğu Anthropic tele çevrilmiyor; parça atlandı");
                None
            }
        })
        .collect()
}

/// Anthropic yanıt gövdesini canonical [`CompletionResponse`]'a normalize eder.
///
/// # Hatalar
/// Gövdede `content` dizisi yoksa [`ProviderError::Server`] (bozuk uç).
pub fn parse_response(body: &Value) -> Result<CompletionResponse, ProviderError> {
    let content = body["content"]
        .as_array()
        .ok_or_else(|| ProviderError::Server {
            message: "yanıt gövdesinde content dizisi eksik".to_string(),
            status: None,
        })?;

    let mut text_parts: Vec<String> = Vec::new();
    let mut tool_calls: Vec<ToolCall> = Vec::new();

    for block in content {
        match block["type"].as_str() {
            Some("text") => text_parts.push(block["text"].as_str().unwrap_or_default().to_string()),
            Some("tool_use") => tool_calls.push(ToolCall::new(
                block["id"].as_str().unwrap_or_default(),
                block["name"].as_str().unwrap_or_default(),
                arguments_to_raw(&block["input"]),
            )),
            Some("thinking") => {}
            other => {
                warn!(block_type = other, "bilinmeyen içerik bloğu atlandı");
            }
        }
    }

    Ok(CompletionResponse {
        content: text_parts.join("\n"),
        tool_calls,
        stop_reason: stop_reason_from_wire(body["stop_reason"].as_str()),
        usage: parse_usage(&body["usage"]),
        model: body["model"].as_str().map(str::to_string),
    })
}

/// Anthropic `usage` nesnesini canonical [`Usage`]'a çevirir.
///
/// Eşleme (core üst-küme kuralı): `input_tokens` zaten kapsayıcıdır;
/// `cache_read_input_tokens`→`cache_read_tokens`,
/// `cache_creation_input_tokens`→`cache_write_tokens`. Thinking token sayısı
/// usage'da ayrı raporlanmadığı için `reasoning_tokens` 0 kalır. `usage`
/// yoksa sıfır Usage döner (sayı uydurma yasağı).
#[must_use]
pub fn parse_usage(usage: &Value) -> Usage {
    if !usage.is_object() {
        return Usage::default();
    }
    Usage {
        input_tokens: usage["input_tokens"].as_u64().unwrap_or(0),
        output_tokens: usage["output_tokens"].as_u64().unwrap_or(0),
        reasoning_tokens: 0,
        cache_read_tokens: usage["cache_read_input_tokens"].as_u64().unwrap_or(0),
        cache_write_tokens: usage["cache_creation_input_tokens"].as_u64().unwrap_or(0),
    }
}

/// Anthropic `stop_reason` dizgisini canonical [`StopReason`]a çevirir.
/// Bilinmeyen değerler `Stop`'a düşer ve uyarı yazılır (sessiz veri kaybı
/// görünür kılınır — compatible wire paritesi).
#[must_use]
pub fn stop_reason_from_wire(reason: Option<&str>) -> StopReason {
    match reason {
        None | Some("end_turn" | "stop_sequence") => StopReason::Stop,
        Some("tool_use") => StopReason::ToolCalls,
        Some("max_tokens") => StopReason::Length,
        Some("refusal") => StopReason::ContentFilter,
        Some(other) => {
            warn!(
                reason = other,
                "bilinmeyen Anthropic stop_reason; Stop'a düşürüldü"
            );
            StopReason::Stop
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use hermes_core::{MediaData, ToolSpec};
    use serde_json::json;

    use super::*;

    fn request_with_everything() -> CompletionRequest {
        CompletionRequest::new(
            "claude-sonnet-4-6",
            vec![
                Message::system("Sen bir yardımcısın."),
                Message::user("İstanbul'da hava nasıl?"),
                Message::assistant_tool_calls(vec![ToolCall::new(
                    "toolu_1",
                    "get_weather",
                    r#"{"city":"İstanbul"}"#,
                )]),
                Message::tool_result("toolu_1", "20°C, parçalı bulutlu"),
                Message::tool_result("toolu_1", "ikinci sonuç"),
            ],
        )
        .with_tools(vec![ToolSpec::new(
            "get_weather",
            "Şehir hava durumu",
            json!({ "type": "object", "properties": {} }),
        )])
        .with_temperature(0.3)
    }

    #[test]
    fn builds_full_request_body_with_separate_system() {
        let body = build_request_body(&request_with_everything(), false);

        assert_eq!(body["model"], "claude-sonnet-4-6");
        // max_tokens zorunludur; istekte yoksa varsayılan yazılır.
        assert_eq!(body["max_tokens"], DEFAULT_MAX_OUTPUT_TOKENS);
        assert_eq!(body["temperature"], 0.3);
        assert!(body["stream"].is_null());

        // system ayrı üst-alan; mesaj dizisinde system yok.
        assert_eq!(body["system"], "Sen bir yardımcısın.");
        let messages = body["messages"].as_array().unwrap();
        assert_eq!(messages.len(), 3);
        assert_eq!(messages[0]["role"], "user");
        assert_eq!(messages[0]["content"], "İstanbul'da hava nasıl?");
        assert_eq!(messages[1]["role"], "assistant");

        // Assistant tool_use bloğu: input NESNE olarak yazılır.
        let tool_use = &messages[1]["content"][0];
        assert_eq!(tool_use["type"], "tool_use");
        assert_eq!(tool_use["id"], "toolu_1");
        assert_eq!(tool_use["name"], "get_weather");
        assert_eq!(tool_use["input"]["city"], "İstanbul");

        // Art arda tool mesajları TEK user mesajında birleşir.
        assert_eq!(messages[2]["role"], "user");
        let results = messages[2]["content"].as_array().unwrap();
        assert_eq!(results.len(), 2);
        assert_eq!(results[0]["type"], "tool_result");
        assert_eq!(results[0]["tool_use_id"], "toolu_1");
        assert_eq!(results[0]["content"], "20°C, parçalı bulutlu");
        assert_eq!(results[1]["content"], "ikinci sonuç");

        let tools = body["tools"].as_array().unwrap();
        assert_eq!(tools[0]["name"], "get_weather");
        assert_eq!(tools[0]["input_schema"]["type"], "object");
    }

    #[test]
    fn system_and_developer_texts_join_with_blank_line() {
        let messages = vec![
            Message::system("birinci"),
            Message::system("ikinci"),
            Message::user("selam"),
        ];
        assert_eq!(
            build_system_text(&messages).as_deref(),
            Some("birinci\n\nikinci")
        );
        assert!(build_system_text(&[Message::user("yalnız")]).is_none());
    }

    #[test]
    fn tool_result_after_plain_user_opens_new_message() {
        // Tool sonucundan ÖNCE düz user mesajı varsa birleşme YAPILMAZ:
        // tool_result, tool_use'u hemen takip etmezse API reddeder.
        let messages = vec![
            Message::user("ara soru"),
            Message::tool_result("toolu_1", "sonuç"),
        ];
        let wire = build_messages(&messages);
        assert_eq!(wire.len(), 2);
        assert_eq!(wire[0]["content"], "ara soru");
        assert_eq!(wire[1]["content"][0]["type"], "tool_result");
    }

    #[test]
    fn explicit_max_output_tokens_wins_over_default() {
        let mut request = request_with_everything();
        request.max_output_tokens = Some(1024);
        let body = build_request_body(&request, true);
        assert_eq!(body["max_tokens"], 1024);
        assert_eq!(body["stream"], true);
    }

    #[test]
    fn image_block_maps_to_base64_source_and_audio_is_skipped() {
        let message = Message {
            content: vec![
                ContentBlock::text("Bu ne?"),
                ContentBlock::Image {
                    media_type: "image/png".to_string(),
                    data: MediaData::Base64 {
                        data: "aGVsbG8=".to_string(),
                    },
                },
                ContentBlock::Audio {
                    media_type: "audio/wav".to_string(),
                    data: MediaData::Base64 {
                        data: "c2VsYW0=".to_string(),
                    },
                },
            ],
            ..Message::new(Role::User)
        };
        let body = build_request_body(&CompletionRequest::new("m", vec![message]), false);
        let content = body["messages"][0]["content"].as_array().unwrap();
        assert_eq!(content.len(), 2, "ses bloğu atlanmalı");
        assert_eq!(content[0]["type"], "text");
        assert_eq!(content[1]["type"], "image");
        assert_eq!(content[1]["source"]["type"], "base64");
        assert_eq!(content[1]["source"]["media_type"], "image/png");
    }

    #[test]
    fn empty_assistant_content_becomes_single_empty_text_block() {
        let message = Message::assistant_text("");
        let wire = build_messages(&[message]);
        assert_eq!(wire[0]["content"][0]["type"], "text");
        assert_eq!(wire[0]["content"][0]["text"], "");
    }

    #[test]
    fn invalid_tool_arguments_are_wrapped_in_marker_object() {
        let message = Message::assistant_tool_calls(vec![ToolCall::new(
            "toolu_bad",
            "broken",
            "bu json değil",
        )]);
        let wire = build_messages(&[message]);
        let input = &wire[0]["content"][0]["input"];
        assert!(input["_hermes_invalid_arguments"].is_string());
    }

    #[test]
    fn parses_full_response_fixture() {
        let fixture: Value = serde_json::from_str(
            r#"{
                "id": "msg_123",
                "type": "message",
                "role": "assistant",
                "model": "claude-sonnet-4-6",
                "content": [
                    { "type": "text", "text": "Bakayım:" },
                    {
                        "type": "tool_use",
                        "id": "toolu_9",
                        "name": "get_weather",
                        "input": { "city": "Paris" }
                    }
                ],
                "stop_reason": "tool_use",
                "usage": {
                    "input_tokens": 20,
                    "output_tokens": 7,
                    "cache_read_input_tokens": 4,
                    "cache_creation_input_tokens": 2
                }
            }"#,
        )
        .unwrap();

        let response = parse_response(&fixture).unwrap();
        assert_eq!(response.model, Some("claude-sonnet-4-6".to_string()));
        assert_eq!(response.content, "Bakayım:");
        assert_eq!(
            response.tool_calls,
            vec![ToolCall::new(
                "toolu_9",
                "get_weather",
                r#"{"city":"Paris"}"#
            )]
        );
        assert_eq!(response.stop_reason, StopReason::ToolCalls);
        assert_eq!(
            response.usage,
            Usage {
                input_tokens: 20,
                output_tokens: 7,
                cache_read_tokens: 4,
                cache_write_tokens: 2,
                ..Usage::default()
            }
        );
    }

    #[test]
    fn missing_content_array_is_server_error() {
        let err = parse_response(&json!({ "error": { "message": "nope" } })).unwrap_err();
        assert!(matches!(err, ProviderError::Server { .. }));
    }

    #[test]
    fn tool_use_without_input_defaults_to_empty_object() {
        let fixture = json!({
            "content": [{ "type": "tool_use", "id": "t", "name": "ping" }],
            "stop_reason": "tool_use"
        });
        let response = parse_response(&fixture).unwrap();
        assert_eq!(response.tool_calls[0].arguments, "{}");
    }

    #[test]
    fn maps_stop_reasons_and_unknown_falls_back_to_stop() {
        assert_eq!(stop_reason_from_wire(Some("end_turn")), StopReason::Stop);
        assert_eq!(
            stop_reason_from_wire(Some("stop_sequence")),
            StopReason::Stop
        );
        assert_eq!(
            stop_reason_from_wire(Some("tool_use")),
            StopReason::ToolCalls
        );
        assert_eq!(
            stop_reason_from_wire(Some("max_tokens")),
            StopReason::Length
        );
        assert_eq!(
            stop_reason_from_wire(Some("refusal")),
            StopReason::ContentFilter
        );
        assert_eq!(stop_reason_from_wire(Some("tuhaf")), StopReason::Stop);
        assert_eq!(stop_reason_from_wire(None), StopReason::Stop);
    }

    #[test]
    fn parses_usage_including_cache_families() {
        let usage = parse_usage(&json!({
            "input_tokens": 10,
            "output_tokens": 3,
            "cache_read_input_tokens": 6,
            "cache_creation_input_tokens": 1
        }));
        assert_eq!(
            usage,
            Usage {
                input_tokens: 10,
                output_tokens: 3,
                cache_read_tokens: 6,
                cache_write_tokens: 1,
                ..Usage::default()
            }
        );
        assert_eq!(parse_usage(&Value::Null), Usage::default());
    }
}
