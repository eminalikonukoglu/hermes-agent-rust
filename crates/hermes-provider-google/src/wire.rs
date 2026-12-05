//! Wire dönüşümü: canonical istek/yanıt tipleri ⇄ Gemini `generateContent`
//! JSON (docs/04 §1.1 #3'ün native P2 katmanı).
//!
//! Gemini wire'ının OpenAI'dan farklı yönleri:
//! - Mesaj dizisi `contents[].parts[]` modelidir; roller `user`/`model`.
//! - `system` ayrı `systemInstruction` alanında.
//! - Tool tanımı `tools[].functionDeclarations[]` altındadır.
//! - Tool çağrısı `functionCall {name, args}` (id yoktur — sentetik üretilir),
//!   tool sonucu `functionResponse {name, response}` (nesne zorunlu).
//! - `finishReason` UPPER_SNAKE değerlerdir (`STOP`, `MAX_TOKENS`, `SAFETY`…).
//! - usage `usageMetadata` altında `*TokenCount` alanlarıdır.
//! - Auth `x-goog-api-key` başlığıyla yapılır.

use hermes_core::{
    CompletionRequest, CompletionResponse, ContentBlock, MediaData, Message, Role, StopReason,
    ToolCall, Usage,
};
use serde_json::{Value, json};
use tracing::warn;

use hermes_provider_compatible::error::ProviderError;

/// Yanıtta tool çağrılarında id olmadığından üretilen sentetik kimlik öneki
/// (compatible `parse_tool_calls` paritesi).
const SYNTHETIC_CALL_PREFIX: &str = "call_";

/// [`CompletionRequest`]'i Gemini `generateContent` istek gövdesine çevirir.
///
/// Dönüşüm kuralları:
/// - System/Developer mesajları `systemInstruction.parts[]`'a birleştirilir.
/// - `tools` boşsa alan hiç yazılmaz; her tool `functionDeclarations` altına
///   `parameters` adıyla gider.
/// - `Role::Tool` mesajları `functionResponse` part'larına çevrilir; tool
///   adı, aynı konuşmadaki assistant `tool_calls` id→name eşlemesinden
///   çözülür (Gemini cevaba isim ister).
/// - `response_schema` → `generationConfig.responseMimeType` +
///   `responseJsonSchema`.
/// - `trace_id` tele yazılmaz (correlation bizim tarafımızda çözülür).
#[must_use]
pub fn build_request_body(request: &CompletionRequest, stream: bool) -> Value {
    let mut body = json!({
        "contents": build_contents(&request.messages),
    });

    if let Some(instruction) = build_system_instruction(&request.messages) {
        body["systemInstruction"] = json!({ "parts": [{ "text": instruction }] });
    }

    if !request.tools.is_empty() {
        body["tools"] = json!([
            {
                "functionDeclarations": request
                    .tools
                    .iter()
                    .map(|tool| json!({
                        "name": tool.name,
                        "description": tool.description,
                        "parameters": tool.parameters,
                    }))
                    .collect::<Vec<_>>(),
            }
        ]);
    }

    let mut generation_config = json!({});
    if let Some(temperature) = request.temperature {
        // f32 en-kısa gösterimiyle tele yazılır (compatible wire paritesi).
        if let Ok(temperature_f64) = temperature.to_string().parse::<f64>() {
            generation_config["temperature"] = json!(temperature_f64);
        }
    }
    if let Some(max_tokens) = request.max_output_tokens {
        generation_config["maxOutputTokens"] = json!(max_tokens);
    }
    if let Some(schema) = &request.response_schema {
        generation_config["responseMimeType"] = json!("application/json");
        generation_config["responseJsonSchema"] = json!(schema);
    }
    if generation_config
        .as_object()
        .is_some_and(|map| !map.is_empty())
    {
        body["generationConfig"] = generation_config;
    }

    // stream sinyali URL'de (`:streamGenerateContent?alt=sse`), gövdede değil;
    // gövde iki modda aynıdır.
    let _ = stream;
    body
}

/// System/Developer metinlerini `\n\n` ile birleştirip `systemInstruction`
/// metnini üretir; hiçbiri yoksa `None`.
#[must_use]
pub fn build_system_instruction(messages: &[Message]) -> Option<String> {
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

/// Canonical mesaj dizisini Gemini `contents` dizisine çevirir.
///
/// `Role::Tool` mesajları, cevap verilen tool çağrısının adını konuşmanın
/// önceki assistant `tool_calls`'ından çözer (`functionResponse.name`
/// zorunludur); çözülemeyen id `""` adına düşer.
#[must_use]
pub fn build_contents(messages: &[Message]) -> Vec<Value> {
    let tool_names = tool_name_lookup(messages);
    messages
        .iter()
        .filter_map(|message| match message.role {
            Role::System | Role::Developer => None, // systemInstruction'a gitti
            Role::User => Some(json!({
                "role": "user",
                "parts": parts_to_wire(&message.content),
            })),
            Role::Assistant => Some(json!({
                "role": "model",
                "parts": assistant_parts_to_wire(&message.content, message.tool_calls.as_deref()),
            })),
            Role::Tool => {
                let name = message
                    .tool_call_id
                    .as_deref()
                    .and_then(|id| tool_names.get(id))
                    .map(String::as_str)
                    .unwrap_or_default();
                let result_text = message.text();
                Some(json!({
                    "role": "user",
                    "parts": [function_response_part(name, &result_text)],
                }))
            }
        })
        .collect()
}

/// id → tool name eşlemesi: assistant `tool_calls`'unu tarar.
fn tool_name_lookup(messages: &[Message]) -> std::collections::HashMap<String, String> {
    let mut lookup = std::collections::HashMap::new();
    for message in messages {
        if let Some(calls) = &message.tool_calls {
            for call in calls {
                lookup
                    .entry(call.id.clone())
                    .or_insert_with(|| call.name.clone());
            }
        }
    }
    lookup
}

/// User content bloklarını Gemini parts dizisine çevirir:
/// text → `{text}`, image → `inlineData` (base64) / `fileData` (URL yoksa
/// inline) — Gemini görseli base64 inlineData ister; URL → `fileData`.
/// Ses/Extension uyarıyla atlanır.
fn parts_to_wire(blocks: &[ContentBlock]) -> Vec<Value> {
    blocks
        .iter()
        .filter_map(|block| match block {
            ContentBlock::Text { text } => Some(json!({ "text": text })),
            ContentBlock::Image { media_type, data } => Some(image_part(media_type, data)),
            ContentBlock::Audio { .. } | ContentBlock::Extension { .. } => {
                warn!("ses/extension içerik bloğu Gemini tele çevrilmiyor; parça atlandı");
                None
            }
        })
        .collect()
}

fn image_part(media_type: &str, data: &MediaData) -> Value {
    match data {
        MediaData::Base64 { data } => json!({
            "inlineData": { "mimeType": media_type, "data": data },
        }),
        MediaData::Url { url } => json!({
            "fileData": { "mimeType": media_type, "fileUri": url },
        }),
    }
}

/// Assistant content blokları + kendi tool çağrıları → parts.
/// `ToolCall.arguments` ham metni Gemini `args` NESNESİNE çözülür
/// (functionCall args nesne zorunludur; çözülemeyen metin marker nesneye
/// sarılır — veri kaybı görünür kılınır).
fn assistant_parts_to_wire(blocks: &[ContentBlock], calls: Option<&[ToolCall]>) -> Vec<Value> {
    let mut parts: Vec<Value> = blocks
        .iter()
        .filter_map(|block| match block {
            ContentBlock::Text { text } => Some(json!({ "text": text })),
            ContentBlock::Image { .. }
            | ContentBlock::Audio { .. }
            | ContentBlock::Extension { .. } => {
                warn!("assistant mesajındaki metin-dışı blok Gemini tele çevrilmiyor; atlandı");
                None
            }
        })
        .collect();

    if let Some(calls) = calls {
        parts.extend(calls.iter().map(|call| {
            json!({
                "functionCall": {
                    "name": call.name,
                    "args": arguments_to_object(&call.arguments),
                },
            })
        }));
    }

    if parts.is_empty() {
        parts.push(json!({ "text": "" }));
    }
    parts
}

/// Ham JSON metnini Gemini'nin istediği nesne biçimine çevirir:
/// nesne → aynen; dizge/sayı gibi scalar'lar `{"value": …}` sarmına alınır;
/// geçersiz metin marker nesneye sarılır; boş → `{}`.
#[must_use]
pub fn arguments_to_object(raw: &str) -> Value {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return json!({});
    }
    match serde_json::from_str::<Value>(trimmed) {
        Ok(value @ Value::Object(_)) => value,
        Ok(value) => json!({ "value": value }),
        Err(_) => {
            warn!("tool argümanları JSON nesnesine çözülemedi; marker nesne yazıldı");
            json!({ "_hermes_invalid_arguments": raw })
        }
    }
}

/// `functionResponse` part'ı: `response` **nesne** zorunludur; düz metin
/// sonucu `{"result": metin}` sarmına alınır.
#[must_use]
pub fn function_response_part(name: &str, text: &str) -> Value {
    let response = match serde_json::from_str::<Value>(text.trim()) {
        Ok(value @ Value::Object(_)) => value,
        _ => json!({ "result": text }),
    };
    json!({
        "functionResponse": {
            "name": name,
            "response": response,
        },
    })
}

/// Gemini yanıt gövdesini canonical [`CompletionResponse`]'a normalize eder.
///
/// # Hatalar
/// Gövdede `candidates` dizisi yoksa [`ProviderError::Server`] (bozuk uç).
pub fn parse_response(body: &Value) -> Result<CompletionResponse, ProviderError> {
    let candidate = body["candidates"]
        .as_array()
        .and_then(|candidates| candidates.first())
        .ok_or_else(|| ProviderError::Server {
            message: "yanıt gövdesinde candidates eksik".to_string(),
            status: None,
        })?;

    let (content, tool_calls) = parse_parts(&candidate["content"]["parts"]);

    // Gemini tool niyetini finishReason ile DEĞİL, functionCall part'larıyla
    // taşır ("STOP" + functionCall birlikteliği olağandır). Canonical
    // sözleşmede "tool çalıştır" sinyali StopReason::ToolCalls olduğundan
    // wire Stop, tool_calls varken yükseltilir.
    let stop_reason = crate::wire::promote_tool_stop(
        stop_reason_from_wire(candidate["finishReason"].as_str()),
        !tool_calls.is_empty(),
    );

    Ok(CompletionResponse {
        content,
        tool_calls,
        stop_reason,
        usage: parse_usage(&body["usageMetadata"]),
        model: body["modelVersion"].as_str().map(str::to_string),
    })
}

/// parts dizisini metin + tool çağrılarına ayrıştırır.
/// Metinler `\n` ile birleşir; `thought:true` part'ları non-stream yanıtta
/// canonical karşılığa sahip olmadığından atlanır (uyarı yazılır).
fn parse_parts(parts: &Value) -> (String, Vec<ToolCall>) {
    let mut texts: Vec<String> = Vec::new();
    let mut calls: Vec<ToolCall> = Vec::new();
    if let Some(parts) = parts.as_array() {
        for part in parts {
            if let Some(text) = part["text"].as_str() {
                if part["thought"].as_bool() != Some(true) {
                    texts.push(text.to_string());
                }
            } else if let Some(call) = part["functionCall"].as_object() {
                let name = call.get("name").and_then(Value::as_str).unwrap_or_default();
                let args = call
                    .get("args")
                    .map(|args| serde_json::to_string(args).unwrap_or_else(|_| "{}".to_string()))
                    .unwrap_or_else(|| "{}".to_string());
                calls.push(ToolCall::new(
                    format!("{SYNTHETIC_CALL_PREFIX}{}", calls.len()),
                    name,
                    args,
                ));
            }
        }
    }
    (texts.join("\n"), calls)
}

/// Gemini `usageMetadata` nesnesini canonical [`Usage`]'a çevirir.
///
/// Eşleme: `promptTokenCount`→`input_tokens` (kapsayıcı üst-küme kuralı),
/// `candidatesTokenCount`→`output_tokens`, `thoughtsTokenCount`→
/// `reasoning_tokens`, `cachedContentTokenCount`→`cache_read_tokens`.
/// `usageMetadata` yoksa sıfır Usage döner (sayı uydurma yasağı).
#[must_use]
pub fn parse_usage(usage: &Value) -> Usage {
    if !usage.is_object() {
        return Usage::default();
    }
    Usage {
        input_tokens: usage["promptTokenCount"].as_u64().unwrap_or(0),
        output_tokens: usage["candidatesTokenCount"].as_u64().unwrap_or(0),
        reasoning_tokens: usage["thoughtsTokenCount"].as_u64().unwrap_or(0),
        cache_read_tokens: usage["cachedContentTokenCount"].as_u64().unwrap_or(0),
        cache_write_tokens: 0,
    }
}

/// Gemini `finishReason` dizgisini canonical [`StopReason`]a çevirir.
///
/// Güvenlik ailesi (`SAFETY`, `BLOCKLIST`, `PROHIBITED_CONTENT`, `SPII`,
/// `RECITATION`) `ContentFilter`'a düşer; bilinmeyen değerler `Stop`'a
/// düşer ve uyarı yazılır.
#[must_use]
pub fn stop_reason_from_wire(reason: Option<&str>) -> StopReason {
    match reason {
        None | Some("STOP") => StopReason::Stop,
        Some("MAX_TOKENS") => StopReason::Length,
        Some("SAFETY" | "BLOCKLIST" | "PROHIBITED_CONTENT" | "SPII" | "RECITATION") => {
            StopReason::ContentFilter
        }
        Some(other) => {
            warn!(reason = other, "bilinmeyen finishReason; Stop'a düşürüldü");
            StopReason::Stop
        }
    }
}

/// functionCall part'ları taşıyan yanıtların canonical stop_reason'ını
/// yükseltir: wire `STOP` + functionCall birlikteliği canonical sözleşmede
/// `ToolCalls`'tır (docs/04 §11 normalizasyon invariant'ı — OpenAI
/// `"tool_calls"` finish_reason'ının Gemini karşılığı functionCall
/// part'ıdır; aynı anlamsal yanıt iki provider'da da `ToolCalls` üretmeli).
#[must_use]
pub(crate) fn promote_tool_stop(reason: StopReason, saw_tool_call: bool) -> StopReason {
    if saw_tool_call && reason == StopReason::Stop {
        StopReason::ToolCalls
    } else {
        reason
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use hermes_core::ToolSpec;
    use serde_json::json;

    use super::*;

    fn request_with_everything() -> CompletionRequest {
        CompletionRequest::new(
            "gemini-3.8-flash",
            vec![
                Message::system("Sen bir yardımcısın."),
                Message::user("İstanbul'da hava nasıl?"),
                Message::assistant_tool_calls(vec![ToolCall::new(
                    "call_0",
                    "get_weather",
                    r#"{"city":"İstanbul"}"#,
                )]),
                Message::tool_result("call_0", "20°C, parçalı bulutlu"),
            ],
        )
        .with_tools(vec![ToolSpec::new(
            "get_weather",
            "Şehir hava durumu",
            json!({ "type": "object", "properties": {} }),
        )])
        .with_temperature(0.3)
        .with_max_output_tokens(256)
    }

    #[test]
    fn builds_full_request_body() {
        let body = build_request_body(&request_with_everything(), false);

        // systemInstruction ayrı alan; contents'ta system yok.
        assert_eq!(
            body["systemInstruction"]["parts"][0]["text"],
            "Sen bir yardımcısın."
        );
        let contents = body["contents"].as_array().unwrap();
        assert_eq!(contents.len(), 3);

        // Roller user/model.
        assert_eq!(contents[0]["role"], "user");
        assert_eq!(contents[0]["parts"][0]["text"], "İstanbul'da hava nasıl?");
        assert_eq!(contents[1]["role"], "model");

        // Assistant functionCall: args NESNE olarak yazılır.
        let call = &contents[1]["parts"][0]["functionCall"];
        assert_eq!(call["name"], "get_weather");
        assert_eq!(call["args"]["city"], "İstanbul");

        // Tool sonucu: functionResponse, isim assistant tool_calls'tan gelir.
        let response = &contents[2]["parts"][0]["functionResponse"];
        assert_eq!(response["name"], "get_weather");
        assert_eq!(response["response"]["result"], "20°C, parçalı bulutlu");

        let declarations = body["tools"][0]["functionDeclarations"].as_array().unwrap();
        assert_eq!(declarations[0]["name"], "get_weather");
        assert_eq!(declarations[0]["parameters"]["type"], "object");

        assert_eq!(body["generationConfig"]["temperature"], 0.3);
        assert_eq!(body["generationConfig"]["maxOutputTokens"], 256);
    }

    #[test]
    fn stream_flag_does_not_change_body() {
        let non_stream = build_request_body(&request_with_everything(), false);
        let stream = build_request_body(&request_with_everything(), true);
        assert_eq!(non_stream, stream);
    }

    #[test]
    fn unknown_tool_call_id_falls_back_to_empty_name() {
        let messages = vec![Message::tool_result("bilinmeyen", "sonuç")];
        let contents = build_contents(&messages);
        let response = &contents[0]["parts"][0]["functionResponse"];
        assert_eq!(response["name"], "");
        assert_eq!(response["response"]["result"], "sonuç");
    }

    #[test]
    fn json_object_tool_result_is_sent_verbatim() {
        let messages = vec![Message::tool_result("call_0", r#"{"sicaklik":20}"#)];
        let contents = build_contents(&messages);
        let response = &contents[0]["parts"][0]["functionResponse"];
        assert_eq!(response["response"]["sicaklik"], 20);
    }

    #[test]
    fn response_schema_maps_to_generation_config() {
        let request = request_with_everything()
            .with_response_schema(json!({ "type": "object", "properties": { "answer": {} } }));
        let body = build_request_body(&request, false);
        assert_eq!(
            body["generationConfig"]["responseMimeType"],
            "application/json"
        );
        assert_eq!(
            body["generationConfig"]["responseJsonSchema"]["type"],
            "object"
        );
    }

    #[test]
    fn image_part_maps_to_inline_data_and_url_file_data() {
        let message = Message {
            content: vec![
                ContentBlock::text("Bu ne?"),
                ContentBlock::Image {
                    media_type: "image/png".to_string(),
                    data: MediaData::Base64 {
                        data: "aGVsbG8=".to_string(),
                    },
                },
                ContentBlock::Image {
                    media_type: "image/jpeg".to_string(),
                    data: MediaData::Url {
                        url: "https://example.test/a.jpg".to_string(),
                    },
                },
            ],
            ..Message::new(Role::User)
        };
        let body = build_request_body(&CompletionRequest::new("m", vec![message]), false);
        let parts = body["contents"][0]["parts"].as_array().unwrap();
        assert_eq!(parts[0]["text"], "Bu ne?");
        assert_eq!(parts[1]["inlineData"]["mimeType"], "image/png");
        assert_eq!(parts[1]["inlineData"]["data"], "aGVsbG8=");
        assert_eq!(
            parts[2]["fileData"]["fileUri"],
            "https://example.test/a.jpg"
        );
    }

    #[test]
    fn empty_assistant_content_becomes_single_empty_text_part() {
        let message = Message::assistant_text("");
        let contents = build_contents(&[message]);
        assert_eq!(contents[0]["parts"][0]["text"], "");
    }

    #[test]
    fn invalid_tool_arguments_are_wrapped_in_marker_object() {
        assert_eq!(
            arguments_to_object("bu json değil"),
            json!({ "_hermes_invalid_arguments": "bu json değil" })
        );
        assert_eq!(arguments_to_object(""), json!({}));
        assert_eq!(arguments_to_object("  "), json!({}));
        assert_eq!(arguments_to_object(r#"{"a":1}"#), json!({ "a": 1 }));
        // Scalar argüman nesne sarına alınır (API nesne ister).
        assert_eq!(arguments_to_object("3"), json!({ "value": 3 }));
    }

    #[test]
    fn parses_full_response_fixture() {
        let fixture: Value = serde_json::from_str(
            r#"{
                "candidates": [{
                    "content": {
                        "role": "model",
                        "parts": [
                            { "text": "Bakayım:" },
                            { "functionCall": { "name": "get_weather", "args": { "city": "Paris" } } }
                        ]
                    },
                    "finishReason": "STOP"
                }],
                "usageMetadata": {
                    "promptTokenCount": 20,
                    "candidatesTokenCount": 7,
                    "thoughtsTokenCount": 2,
                    "cachedContentTokenCount": 4
                },
                "modelVersion": "gemini-3.8-flash"
            }"#,
        )
        .unwrap();

        let response = parse_response(&fixture).unwrap();
        assert_eq!(response.model, Some("gemini-3.8-flash".to_string()));
        assert_eq!(response.content, "Bakayım:");
        // Gemini id taşımaz → sentetik id üretilir.
        assert_eq!(
            response.tool_calls,
            vec![ToolCall::new(
                "call_0",
                "get_weather",
                r#"{"city":"Paris"}"#
            )]
        );
        // Gemini functionCall part'ı taşıdığı için canonical stop_reason
        // ToolCalls'a yükseltilir (docs/04 §11 normalizasyon invariant'ı).
        assert_eq!(response.stop_reason, StopReason::ToolCalls);
        assert_eq!(
            response.usage,
            Usage {
                input_tokens: 20,
                output_tokens: 7,
                reasoning_tokens: 2,
                cache_read_tokens: 4,
                ..Usage::default()
            }
        );
    }

    #[test]
    fn multiple_function_calls_get_sequential_synthetic_ids() {
        let fixture = json!({
            "candidates": [{
                "content": { "parts": [
                    { "functionCall": { "name": "a", "args": {} } },
                    { "functionCall": { "name": "b" } }
                ]},
                "finishReason": "STOP"
            }]
        });
        let response = parse_response(&fixture).unwrap();
        assert_eq!(response.tool_calls[0].id, "call_0");
        assert_eq!(response.tool_calls[1].id, "call_1");
        assert_eq!(response.tool_calls[1].arguments, "{}");
        assert_eq!(response.stop_reason, StopReason::ToolCalls);
    }

    #[test]
    fn missing_candidates_is_server_error() {
        let err = parse_response(&json!({ "error": { "message": "nope" } })).unwrap_err();
        assert!(matches!(err, ProviderError::Server { .. }));
    }

    #[test]
    fn thought_parts_are_skipped_in_non_stream_response() {
        let fixture = json!({
            "candidates": [{
                "content": { "parts": [
                    { "text": "iç düşünce", "thought": true },
                    { "text": "cevap" }
                ]},
                "finishReason": "STOP"
            }]
        });
        let response = parse_response(&fixture).unwrap();
        assert_eq!(response.content, "cevap");
    }

    #[test]
    fn maps_finish_reasons_and_unknown_falls_back_to_stop() {
        assert_eq!(stop_reason_from_wire(Some("STOP")), StopReason::Stop);
        assert_eq!(stop_reason_from_wire(None), StopReason::Stop);
        assert_eq!(
            stop_reason_from_wire(Some("MAX_TOKENS")),
            StopReason::Length
        );
        assert_eq!(
            stop_reason_from_wire(Some("SAFETY")),
            StopReason::ContentFilter
        );
        assert_eq!(
            stop_reason_from_wire(Some("PROHIBITED_CONTENT")),
            StopReason::ContentFilter
        );
        // MALFORMED_FUNCTION_CALL gibi tanınmayan değerler Stop'a düşer.
        assert_eq!(
            stop_reason_from_wire(Some("MALFORMED_FUNCTION_CALL")),
            StopReason::Stop
        );
    }

    #[test]
    fn parses_usage_metadata_and_missing_usage() {
        let usage = parse_usage(&json!({
            "promptTokenCount": 5,
            "candidatesTokenCount": 2,
            "thoughtsTokenCount": 1
        }));
        assert_eq!(
            usage,
            Usage {
                input_tokens: 5,
                output_tokens: 2,
                reasoning_tokens: 1,
                ..Usage::default()
            }
        );
        assert_eq!(parse_usage(&Value::Null), Usage::default());
    }
}
