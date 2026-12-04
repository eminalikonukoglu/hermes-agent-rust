//! Wire dönüşümü: canonical istek/yanıt tipleri ⇄ OpenAI `chat.completions` JSON.
//!
//! docs/04-provider-engine.md §3.2'nin "canonical mesaj modeli tel biçim
//! OpenAI formatıdır" ilkesinin somutlaşması. Tüm OpenAI-uyumlu uçlar (openai,
//! openrouter, ollama, google-compat, xAI, DeepSeek, …) aynı dönüşümü paylaşır;
//! provider nüansları profil/quirk katmanına bırakılır.
//!
//! Core sözleşme notları: `ToolCall.arguments` ham JSON **metni** olarak taşınır
//! (base-hermes parity); `Usage.input_tokens` önbellek okumalarını kapsayan
//! üst küme kuralına göre eşlenir (OpenAI `prompt_tokens` zaten kapsayıcıdır).

use serde_json::{Value, json};
use tracing::warn;

use crate::error::ProviderError;
use crate::types::{
    CompletionRequest, CompletionResponse, ContentBlock, MediaData, Message, Role, StopReason,
    ToolCall, Usage,
};

/// Yanıtta tool çağrıları olup `id` verilmmediğinde üretilen sentetik kimlik öneki.
const SYNTHETIC_CALL_PREFIX: &str = "call_";

/// `response_format.json_schema` için kullanılan sabit şema adı (core'un
/// `response_schema: Value` alanı isimsizdir; OpenAI ad zorunlu kılar).
const STRUCTURED_OUTPUT_NAME: &str = "response";

/// `CompletionRequest`'i OpenAI `chat.completions` istek gövdesine çevirir.
///
/// Dönüşüm kuralları:
/// - `tools` boşsa alan tele hiç yazılmaz (katı uçlar boş diziyi reddedebilir).
/// - `temperature`/`max_output_tokens` `None` ise alan yazılmaz (Omit semantiği).
/// - `stream=true` iken `stream_options: {"include_usage": true}` eklenir —
///   usage'ı son chunk'ta talep etmek için (§6 madde 4).
/// - `response_schema` varsa `response_format: {type: "json_schema", …}` olur.
/// - `trace_id` tele yazılmaz: izleme/correlation bizim tarafımızda
///   (log/tracing yüzeyi) çözümlenir; provider'a özel istek alanı değildir.
#[must_use]
pub fn build_request_body(request: &CompletionRequest, stream: bool) -> Value {
    let mut body = json!({
        "model": request.model,
        "messages": request.messages.iter().map(message_to_wire).collect::<Vec<_>>(),
        "stream": stream,
    });

    if !request.tools.is_empty() {
        body["tools"] = json!(
            request
                .tools
                .iter()
                .map(|tool| {
                    json!({
                        "type": "function",
                        "function": {
                            "name": tool.name,
                            "description": tool.description,
                            "parameters": tool.parameters,
                        }
                    })
                })
                .collect::<Vec<_>>()
        );
    }

    if let Some(max_tokens) = request.max_output_tokens {
        body["max_tokens"] = json!(max_tokens);
    }
    if let Some(temperature) = request.temperature {
        // f32 en-kısa gösterimiyle tele yazılır: f64'e doğrudan genişletme 0.3
        // için 0.30000001192092896 gibi gürültü üretir. NaN/sonsuz gibi tele
        // yazılamayan değerler alanı hiç yazmaz (Omit).
        if let Ok(temperature_f64) = temperature.to_string().parse::<f64>() {
            body["temperature"] = json!(temperature_f64);
        }
    }
    if stream {
        body["stream_options"] = json!({ "include_usage": true });
    }
    if let Some(schema) = &request.response_schema {
        body["response_format"] = json!({
            "type": "json_schema",
            "json_schema": {
                "name": STRUCTURED_OUTPUT_NAME,
                "schema": schema,
                "strict": false,
            }
        });
    }
    body
}

/// OpenAI yanıt gövdesini canonical [`CompletionResponse`]'a normalize eder.
///
/// # Hatalar
/// Gövde `choices` taşımıyorsa [`ProviderError::Server`] (bozuk/uyumsuz uç).
pub fn parse_response(body: &Value) -> Result<CompletionResponse, ProviderError> {
    let choice = body["choices"]
        .as_array()
        .and_then(|choices| choices.first())
        .ok_or_else(|| ProviderError::Server {
            message: "yanıt gövdesinde choices eksik".to_string(),
            status: None,
        })?;

    let message_json = &choice["message"];

    Ok(CompletionResponse {
        content: parse_content(&message_json["content"]),
        tool_calls: parse_tool_calls(&message_json["tool_calls"]),
        stop_reason: stop_reason_from_wire(choice["finish_reason"].as_str()),
        usage: parse_usage(&body["usage"]),
        model: body["model"].as_str().map(str::to_string),
    })
}

/// OpenAI `usage` nesnesini canonical [`Usage`]'a çevirir.
///
/// Eşleme (core'un üst-küme kuralıyla hizalı): `prompt_tokens`→`input_tokens`
/// (zaten önbellek okumalarını kapsar), `completion_tokens`→`output_tokens`,
/// `completion_tokens_details.reasoning_tokens`→`reasoning_tokens`,
/// `prompt_tokens_details.cached_tokens`→`cache_read_tokens`. DeepSeek'in
/// `prompt_cache_hit_tokens` alanı ikinci kaynak olarak tanınır.
/// `cache_write_tokens` OpenAI-uyumlu uçlarda rapor edilmez → 0 kalır.
/// `usage` yoksa sıfır Usage döner (sayı uydurma yasağı; üst katman
/// "estimation" bayrağıyla kaydeder).
#[must_use]
pub fn parse_usage(usage: &Value) -> Usage {
    if !usage.is_object() {
        return Usage::default();
    }
    let cache_read_tokens = usage["prompt_tokens_details"]["cached_tokens"]
        .as_u64()
        .or_else(|| usage["prompt_cache_hit_tokens"].as_u64())
        .unwrap_or(0);
    Usage {
        input_tokens: usage["prompt_tokens"].as_u64().unwrap_or(0),
        output_tokens: usage["completion_tokens"].as_u64().unwrap_or(0),
        reasoning_tokens: usage["completion_tokens_details"]["reasoning_tokens"]
            .as_u64()
            .unwrap_or(0),
        cache_read_tokens,
        cache_write_tokens: 0,
    }
}

/// OpenAI `finish_reason` dizgisini canonical [`StopReason`]a çevirir.
/// Bilinmeyen değerler core sözleşmesinde karşılıksızdır → `Stop`'a düşer ve
/// uyarı yazılır (sessiz veri kaybı görünür kılınır).
#[must_use]
pub fn stop_reason_from_wire(reason: Option<&str>) -> StopReason {
    match reason {
        None | Some("stop") => StopReason::Stop,
        Some("tool_calls" | "function_call") => StopReason::ToolCalls,
        Some("length" | "max_tokens") => StopReason::Length,
        Some("content_filter") => StopReason::ContentFilter,
        Some(other) => {
            warn!(reason = other, "bilinmeyen finish_reason; Stop'a düşürüldü");
            StopReason::Stop
        }
    }
}

/// Tool çağrı `arguments` alanını core'un ham-metin kuralına çevirir:
/// hem JSON metni (OpenAI standardı) hem de doğrudan object (bazı uyumlu
/// uçlar) kabul edilir; sonuç daima çözümlenebilir JSON metnidir.
/// - JSON metni → aynen taşınır (çözümleme sorumluluğu `ToolCall::parse_arguments`'ın).
/// - Object → JSON metnine serileştirilir.
/// - Eksik/boş → `{}` (parametresiz çağrı).
#[must_use]
pub fn arguments_to_raw(raw: &Value) -> String {
    match raw {
        Value::String(text) if !text.trim().is_empty() => text.clone(),
        Value::Null | Value::String(_) => "{}".to_string(),
        other => serde_json::to_string(other).unwrap_or_else(|_| "{}".to_string()),
    }
}

fn message_to_wire(message: &Message) -> Value {
    let mut wire = json!({ "role": message.role.as_str() });
    if let Some(name) = &message.name {
        wire["name"] = json!(name);
    }
    match message.role {
        Role::Tool => {
            wire["tool_call_id"] = json!(message.tool_call_id.clone().unwrap_or_default());
            wire["content"] = content_to_wire(&message.content);
        }
        Role::Assistant => {
            let has_tool_calls = message
                .tool_calls
                .as_ref()
                .is_some_and(|calls| !calls.is_empty());
            if message.content.is_empty() && has_tool_calls {
                // Yalnızca tool çağrılı assistant mesajında content:null
                // (OpenAI replay biçimi).
                wire["content"] = Value::Null;
            } else {
                wire["content"] = content_to_wire(&message.content);
            }
            if has_tool_calls {
                wire["tool_calls"] = json!(
                    message
                        .tool_calls
                        .as_ref()
                        .into_iter()
                        .flatten()
                        .map(tool_call_to_wire)
                        .collect::<Vec<_>>()
                );
            }
        }
        Role::System | Role::Developer | Role::User => {
            wire["content"] = content_to_wire(&message.content);
        }
    }
    wire
}

fn tool_call_to_wire(call: &ToolCall) -> Value {
    json!({
        "id": call.id,
        "type": "function",
        "function": { "name": call.name, "arguments": call.arguments },
    })
}

/// İçerik bloklarını OpenAI `content` alanına çevirir:
/// - yalnız metin + tek blok → düz string (en geniş uyumluluk),
/// - yalnız metin + çok blok → `[{type:"text",…}, …]`,
/// - görsel varsa → text + `image_url` parçaları (base64 data URL veya doğrudan URL).
/// - Ses/Extension blokları henüz tele çevrilmez: uyarıyla atlanır
///   (sessiz yetenek düşürme yok — kısıt görünür kılınır).
fn content_to_wire(blocks: &[ContentBlock]) -> Value {
    let has_media = blocks.iter().any(|block| {
        matches!(
            block,
            ContentBlock::Image { .. } | ContentBlock::Audio { .. }
        )
    });
    if !has_media {
        let texts: Vec<&str> = blocks.iter().filter_map(|block| block.as_text()).collect();
        return match texts.len() {
            0 => Value::String(String::new()),
            1 => Value::String(texts[0].to_string()),
            _ => json!(
                texts
                    .into_iter()
                    .map(|text| json!({ "type": "text", "text": text }))
                    .collect::<Vec<_>>()
            ),
        };
    }

    json!(
        blocks
            .iter()
            .filter_map(|block| match block {
                ContentBlock::Text { text } => Some(json!({ "type": "text", "text": text })),
                ContentBlock::Image { media_type, data } => {
                    let url = media_data_to_url(data, media_type);
                    url.map(|url| json!({ "type": "image_url", "image_url": { "url": url } }))
                }
                ContentBlock::Audio { .. } | ContentBlock::Extension { .. } => {
                    warn!(
                        "ses/extension içerik bloğu OpenAI-uyumlu tele çevrilmiyor; parça atlandı"
                    );
                    None
                }
            })
            .collect::<Vec<_>>()
    )
}

/// `MediaData`'yı provider URL'ine çevirir: base64 → data URL; Url → aynen.
/// Uygun olmayan biçim yoksa `None`.
fn media_data_to_url(data: &MediaData, media_type: &str) -> Option<String> {
    match data {
        MediaData::Base64 { data } => Some(format!("data:{media_type};base64,{data}")),
        MediaData::Url { url } => Some(url.clone()),
    }
}

/// Yanıt `content` alanını core'un `String` kuralına çözer: string → aynen;
/// parça dizisi → metin parçaları `\n` ile birleşir; diğer biçimler boş string.
fn parse_content(content: &Value) -> String {
    match content {
        Value::String(text) => text.clone(),
        Value::Array(parts) => {
            let texts: Vec<&str> = parts
                .iter()
                .filter_map(|part| {
                    let text = part["text"].as_str();
                    if text.is_none() && !part.is_null() {
                        warn!("yanıt content parçası metin taşıyor değil; parça atlandı");
                    }
                    text
                })
                .collect();
            texts.join("\n")
        }
        _ => String::new(),
    }
}

fn parse_tool_calls(raw: &Value) -> Vec<ToolCall> {
    raw.as_array()
        .map(|calls| {
            calls
                .iter()
                .enumerate()
                .map(|(index, call)| {
                    let id = call["id"]
                        .as_str()
                        .map(str::to_string)
                        .unwrap_or_else(|| format!("{SYNTHETIC_CALL_PREFIX}{index}"));
                    let name = call["function"]["name"]
                        .as_str()
                        .unwrap_or_default()
                        .to_string();
                    ToolCall::new(id, name, arguments_to_raw(&call["function"]["arguments"]))
                })
                .collect()
        })
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use crate::types::ToolSpec;

    use super::*;

    fn request_with_everything() -> CompletionRequest {
        CompletionRequest::new(
            "gpt-4o-mini",
            vec![
                Message::system("Sen bir yardımcısın."),
                Message::user("İstanbul'da hava nasıl?"),
                Message::assistant_tool_calls(vec![ToolCall::new(
                    "call_1",
                    "get_weather",
                    r#"{"city":"İstanbul"}"#,
                )]),
                Message::tool_result("call_1", "20°C, parçalı bulutlu"),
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

        assert_eq!(body["model"], "gpt-4o-mini");
        assert_eq!(body["stream"], false);
        assert_eq!(body["max_tokens"], 256);
        assert_eq!(body["temperature"], 0.3);
        assert!(body["stream_options"].is_null());

        let messages = body["messages"].as_array().unwrap();
        assert_eq!(messages[0]["role"], "system");
        assert_eq!(messages[0]["content"], "Sen bir yardımcısın.");

        // Tool çağrılı assistant: content:null + tool_calls (ham JSON metni argüman).
        assert_eq!(messages[2]["role"], "assistant");
        assert!(messages[2]["content"].is_null());
        let calls = messages[2]["tool_calls"].as_array().unwrap();
        assert_eq!(calls[0]["id"], "call_1");
        assert_eq!(calls[0]["type"], "function");
        assert_eq!(calls[0]["function"]["name"], "get_weather");
        assert_eq!(calls[0]["function"]["arguments"], r#"{"city":"İstanbul"}"#);

        // Tool sonuç mesajı: role:"tool" + tool_call_id.
        assert_eq!(messages[3]["role"], "tool");
        assert_eq!(messages[3]["tool_call_id"], "call_1");
        assert_eq!(messages[3]["content"], "20°C, parçalı bulutlu");

        let tools = body["tools"].as_array().unwrap();
        assert_eq!(tools[0]["type"], "function");
        assert_eq!(tools[0]["function"]["name"], "get_weather");
        assert_eq!(tools[0]["function"]["description"], "Şehir hava durumu");
        assert_eq!(tools[0]["function"]["parameters"]["type"], "object");
    }

    #[test]
    fn stream_body_carries_stream_options() {
        let body = build_request_body(&request_with_everything(), true);
        assert_eq!(body["stream"], true);
        assert_eq!(body["stream_options"]["include_usage"], true);
    }

    #[test]
    fn omits_unset_fields_and_maps_response_schema() {
        let mut request = request_with_everything();
        request.tools.clear();
        request.temperature = None;
        request.max_output_tokens = None;
        request = request
            .with_response_schema(json!({ "type": "object", "properties": { "answer": {} } }));
        let body = build_request_body(&request, false);
        assert!(body.get("tools").is_none());
        assert!(body.get("temperature").is_none());
        assert!(body.get("max_tokens").is_none());
        assert_eq!(body["response_format"]["type"], "json_schema");
        assert_eq!(body["response_format"]["json_schema"]["name"], "response");
        assert_eq!(body["response_format"]["json_schema"]["strict"], false);
        assert_eq!(
            body["response_format"]["json_schema"]["schema"]["type"],
            "object"
        );
    }

    #[test]
    fn image_becomes_data_url_part() {
        let message = Message::new(Role::User);
        let message = Message {
            content: vec![
                ContentBlock::text("Bu ne?"),
                ContentBlock::Image {
                    media_type: "image/png".to_string(),
                    data: MediaData::Base64 {
                        data: "aGVsbG8=".to_string(),
                    },
                },
            ],
            ..message
        };
        let body = build_request_body(&CompletionRequest::new("m", vec![message]), false);
        let parts = body["messages"][0]["content"].as_array().unwrap();
        assert_eq!(parts[0]["type"], "text");
        assert_eq!(parts[1]["type"], "image_url");
        assert_eq!(
            parts[1]["image_url"]["url"],
            "data:image/png;base64,aGVsbG8="
        );
    }

    #[test]
    fn image_url_variant_passes_url_through() {
        let message = Message {
            content: vec![ContentBlock::Image {
                media_type: "image/jpeg".to_string(),
                data: MediaData::Url {
                    url: "https://example.test/a.jpg".to_string(),
                },
            }],
            ..Message::new(Role::User)
        };
        let body = build_request_body(&CompletionRequest::new("m", vec![message]), false);
        assert_eq!(
            body["messages"][0]["content"][0]["image_url"]["url"],
            "https://example.test/a.jpg"
        );
    }

    #[test]
    fn parses_full_response_fixture() {
        let fixture: Value = serde_json::from_str(
            r#"{
                "id": "chatcmpl-123",
                "model": "gpt-4o-mini",
                "choices": [{
                    "index": 0,
                    "message": {
                        "role": "assistant",
                        "content": "Bugün hava güneşli.",
                        "tool_calls": [{
                            "id": "call_9",
                            "type": "function",
                            "function": {
                                "name": "get_weather",
                                "arguments": "{\"city\":\"Paris\"}"
                            }
                        }]
                    },
                    "finish_reason": "tool_calls"
                }],
                "usage": {
                    "prompt_tokens": 20,
                    "completion_tokens": 7,
                    "completion_tokens_details": { "reasoning_tokens": 2 },
                    "prompt_tokens_details": { "cached_tokens": 8 }
                }
            }"#,
        )
        .unwrap();

        let response = parse_response(&fixture).unwrap();
        assert_eq!(response.model, Some("gpt-4o-mini".to_string()));
        assert_eq!(response.content, "Bugün hava güneşli.");
        assert_eq!(
            response.tool_calls,
            vec![ToolCall::new(
                "call_9",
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
                reasoning_tokens: 2,
                cache_read_tokens: 8,
                cache_write_tokens: 0
            }
        );
    }

    #[test]
    fn accepts_arguments_as_object_and_string_and_missing() {
        // (e) sözleşme testi: string ham metin olarak taşınır, object
        // JSON metnine serileştirilir, eksik alan {} olur.
        assert_eq!(arguments_to_raw(&json!("{\"a\":1}")), "{\"a\":1}");
        assert_eq!(arguments_to_raw(&json!({ "a": 1 })), "{\"a\":1}");
        assert_eq!(arguments_to_raw(&Value::Null), "{}");
        assert_eq!(
            arguments_to_raw(&json!("bozuk {")),
            "bozuk {",
            "ham metin olduğu gibi taşınır; çözümleme hatası sonradan görünür"
        );
    }

    #[test]
    fn parses_array_content_and_missing_usage() {
        let fixture: Value = serde_json::from_str(
            r#"{
                "model": "gemini-compat",
                "choices": [{
                    "message": {
                        "role": "assistant",
                        "content": [
                            { "type": "text", "text": "selam" },
                            { "type": "text", "text": "naber" }
                        ]
                    },
                    "finish_reason": null
                }]
            }"#,
        )
        .unwrap();

        let response = parse_response(&fixture).unwrap();
        assert_eq!(response.model, Some("gemini-compat".to_string()));
        assert_eq!(response.content, "selam\nnaber");
        assert_eq!(response.stop_reason, StopReason::Stop);
        assert_eq!(response.usage, Usage::default());
    }

    #[test]
    fn maps_finish_reasons_and_unknown_falls_back_to_stop() {
        assert_eq!(stop_reason_from_wire(Some("stop")), StopReason::Stop);
        assert_eq!(
            stop_reason_from_wire(Some("tool_calls")),
            StopReason::ToolCalls
        );
        assert_eq!(
            stop_reason_from_wire(Some("function_call")),
            StopReason::ToolCalls
        );
        assert_eq!(stop_reason_from_wire(Some("length")), StopReason::Length);
        assert_eq!(
            stop_reason_from_wire(Some("content_filter")),
            StopReason::ContentFilter
        );
        assert_eq!(stop_reason_from_wire(Some("eos")), StopReason::Stop);
        assert_eq!(stop_reason_from_wire(None), StopReason::Stop);
    }

    #[test]
    fn parses_deepseek_cache_field_and_missing_choices_error() {
        let usage = parse_usage(
            &json!({ "prompt_tokens": 5, "completion_tokens": 2, "prompt_cache_hit_tokens": 3 }),
        );
        assert_eq!(usage.cache_read_tokens, 3);
        assert_eq!(usage.total(), 7);

        let err = parse_response(&json!({ "error": { "message": "nope" } })).unwrap_err();
        assert!(matches!(err, ProviderError::Server { .. }));
    }

    #[test]
    fn missing_tool_call_id_gets_synthetic_call_id() {
        let fixture: Value = serde_json::from_str(
            r#"{
                "model": "m",
                "choices": [{
                    "message": {
                        "role": "assistant",
                        "content": null,
                        "tool_calls": [
                            { "function": { "name": "a", "arguments": "{}" } },
                            { "id": "real", "function": { "name": "b", "arguments": "{}" } }
                        ]
                    },
                    "finish_reason": "tool_calls"
                }]
            }"#,
        )
        .unwrap();
        let response = parse_response(&fixture).unwrap();
        assert_eq!(response.tool_calls[0].id, "call_0");
        assert_eq!(response.tool_calls[1].id, "real");
    }
}
