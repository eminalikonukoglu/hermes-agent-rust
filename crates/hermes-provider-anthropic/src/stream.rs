//! Anthropic Messages SSE akışının normalize edilmiş [`StreamEvent`]
//! dizisine çevrilmesi (docs/04 §6: agent loop yalnızca tek olay tipi tanır).
//!
//! Anthropic SSE çerçeveleri `event: <ad>` + `data: <json>` çiftlerinden
//! oluşur; [`SseDecoder`] (compatible) `event:` alanını yok saydığından
//! dispatch, her payload'ın taşıdığı zorunlu `type` alanına yapılır:
//!
//! - `message_start` → [`StreamEvent::Start`] (+ giriş usage'ı)
//! - `content_block_start`(`tool_use`) → id/name açan [`StreamEvent::ToolCallDelta`]
//! - `content_block_delta`(`text_delta`) → [`StreamEvent::TextDelta`]
//! - `content_block_delta`(`input_json_delta`) → args parçası taşıyan
//!   [`StreamEvent::ToolCallDelta`] (parçalar index'e göre birleşir)
//! - `content_block_delta`(`thinking_delta`) → [`StreamEvent::ReasoningDelta`]
//! - `message_delta` → kapanış `stop_reason` + çıktı token sayısı
//! - `message_stop` → tam bir [`StreamEvent::Finish`]
//! - `ping` → keepalive, payload'a dokunmaz
//! - `error` → [`ProviderError`] akış öğesi olarak iletilir

use hermes_core::{StopReason, StreamEvent, Usage};
use tracing::warn;

use hermes_provider_compatible::error::ProviderError;
use hermes_provider_compatible::sse::{DEGRADED_KEEPALIVE_LIMIT, SseDecoder, SseFrame};

/// JSON-olmayan `data:` gövdesi için sabit hata mesajı (compatible paritesi;
/// gövde içeriği mesaja yazılmaz — secret sızıntı yasağı).
const NON_JSON_MESSAGE: &str = "provider akışı JSON-olmayan SSE verisi içeriyor";

/// Yalnızca keepalive/boş çerçeve içeren bozuk akış için sabit hata mesajı.
const DEGRADED_MESSAGE: &str =
    "degraded gateway: akışta message_start yok (yalnızca boş SSE çerçeveleri)";

/// Anthropic SSE akışını normalize eden durum makinesi.
///
/// Bir akışta tam bir kez `Finish` yayınlar; usage'ı `message_start`
/// (giriş tarafı) ve `message_delta` (çıktı tarafı) arasında biriktirir.
#[derive(Debug, Default)]
pub struct AnthropicStreamNormalizer {
    decoder: SseDecoder,
    started: bool,
    finished: bool,
    usage: Usage,
    stop_reason: Option<StopReason>,
    empty_frames: u32,
    payload_frames: u32,
}

impl AnthropicStreamNormalizer {
    /// Boş normalizatör.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Yeni baytları besler; üretilen olayları sırayla döndürür.
    ///
    /// # Hatalar
    /// - JSON-olmayan `data:` payload'ı → [`ProviderError::Server`]
    /// - payload görmeksizin [`DEGRADED_KEEPALIVE_LIMIT`] boş çerçeveyi
    ///   aşmak → [`ProviderError::Server`] (degraded gateway)
    /// - `error` SSE olayı → provider hata tipine göre sınıflandırma
    pub fn feed(&mut self, chunk: &[u8]) -> Result<Vec<StreamEvent>, ProviderError> {
        let mut events = Vec::new();
        for frame in self.decoder.push(chunk) {
            self.absorb(frame, &mut events)?;
        }
        self.check_degraded()?;
        Ok(events)
    }

    /// Akış sonunu işler: kesik çerçeveyi tolerate eder, `Finish`'i henüz
    /// yayınlanmadıysa yayınlar.
    ///
    /// # Hatalar
    /// Hiç payload gelmeden akış kapandıysa [`ProviderError::Server`]
    /// (degraded gateway — üst katman non-streaming'e düşebilir).
    pub fn finish(&mut self) -> Result<Vec<StreamEvent>, ProviderError> {
        let mut events = Vec::new();
        for frame in self.decoder.finish() {
            self.absorb(frame, &mut events)?;
        }
        if self.payload_frames == 0 {
            return Err(ProviderError::Server {
                message: DEGRADED_MESSAGE.to_string(),
                status: None,
            });
        }
        self.emit_finish(&mut events);
        Ok(events)
    }

    fn check_degraded(&self) -> Result<(), ProviderError> {
        if self.payload_frames == 0 && self.empty_frames >= DEGRADED_KEEPALIVE_LIMIT {
            return Err(ProviderError::Server {
                message: DEGRADED_MESSAGE.to_string(),
                status: None,
            });
        }
        Ok(())
    }

    fn emit_finish(&mut self, events: &mut Vec<StreamEvent>) {
        if self.started && !self.finished {
            self.finished = true;
            events.push(StreamEvent::Finish {
                usage: self.usage,
                stop_reason: self.stop_reason.unwrap_or(StopReason::Stop),
            });
        }
    }

    fn absorb(
        &mut self,
        frame: SseFrame,
        events: &mut Vec<StreamEvent>,
    ) -> Result<(), ProviderError> {
        match frame {
            SseFrame::Empty => {
                self.empty_frames += 1;
                Ok(())
            }
            SseFrame::Data(data) => {
                self.payload_frames += 1;
                self.empty_frames = 0;
                let payload: serde_json::Value =
                    serde_json::from_str(data.trim()).map_err(|_| ProviderError::Server {
                        message: NON_JSON_MESSAGE.to_string(),
                        status: None,
                    })?;
                self.absorb_payload(&payload, events)
            }
        }
    }

    fn absorb_payload(
        &mut self,
        payload: &serde_json::Value,
        events: &mut Vec<StreamEvent>,
    ) -> Result<(), ProviderError> {
        match payload["type"].as_str() {
            Some("message_start") => {
                if !self.started {
                    self.started = true;
                    events.push(StreamEvent::Start {
                        model: payload["message"]["model"].as_str().map(str::to_string),
                    });
                }
                self.absorb_usage(&payload["message"]["usage"]);
            }
            Some("content_block_start") => {
                self.absorb_block_start(payload, events);
            }
            Some("content_block_delta") => {
                self.absorb_block_delta(payload, events);
            }
            Some("message_delta") => {
                if let Some(reason) = payload["delta"]["stop_reason"].as_str() {
                    self.stop_reason = Some(crate::wire::stop_reason_from_wire(Some(reason)));
                }
                self.absorb_usage(&payload["usage"]);
            }
            Some("message_stop") => self.emit_finish(events),
            // ping/content_block_stop: keepalive ve blok kapanışı — olay üretmez.
            Some("ping" | "content_block_stop") => {}
            // Anthropic akış içi hata olayı: feed hatayla kesilir; pump bu
            // hatayı tek `Err` akış öğesi olarak taşır (çekirdek sözleşme).
            Some("error") => return Err(error_from_payload(payload)),
            other => warn!(event_type = other, "bilinmeyen Anthropic SSE olayı atlandı"),
        }
        Ok(())
    }

    /// `content_block_start`: `tool_use` bloğunun id/name'ini açan ToolCallDelta.
    /// text/thinking başlangıçları veri taşımadığı için olay üretmez.
    fn absorb_block_start(&mut self, payload: &serde_json::Value, events: &mut Vec<StreamEvent>) {
        let block = &payload["content_block"];
        if block["type"] == "tool_use" {
            events.push(StreamEvent::ToolCallDelta {
                index: block_index(payload),
                id: block["id"].as_str().map(str::to_string),
                name: block["name"].as_str().map(str::to_string),
                arguments_fragment: None,
            });
        }
    }

    /// `content_block_delta`: text_delta / input_json_delta / thinking_delta.
    fn absorb_block_delta(&mut self, payload: &serde_json::Value, events: &mut Vec<StreamEvent>) {
        let delta = &payload["delta"];
        match delta["type"].as_str() {
            Some("text_delta") => {
                if let Some(text) = delta["text"].as_str()
                    && !text.is_empty()
                {
                    events.push(StreamEvent::TextDelta {
                        delta: text.to_string(),
                    });
                }
            }
            Some("input_json_delta") => {
                if let Some(fragment) = delta["partial_json"].as_str() {
                    events.push(StreamEvent::ToolCallDelta {
                        index: block_index(payload),
                        id: None,
                        name: None,
                        arguments_fragment: Some(fragment.to_string()),
                    });
                }
            }
            Some("thinking_delta") => {
                if let Some(thinking) = delta["thinking"].as_str()
                    && !thinking.is_empty()
                {
                    events.push(StreamEvent::ReasoningDelta {
                        delta: thinking.to_string(),
                    });
                }
            }
            // signature_delta: imza verisi; canonical olaya karşılığı yok.
            Some("signature_delta") => {}
            other => warn!(delta_type = other, "bilinmeyen content_block_delta tipi"),
        }
    }

    /// usage biriktirme: `input_tokens` `message_start`'tan, `output_tokens`
    /// `message_delta`'dan gelir; sonraki değerler eskisinin ÜZERİNE yazılır
    /// (Anthropic kümülatif değil nokta değer raporlar).
    fn absorb_usage(&mut self, usage: &serde_json::Value) {
        if !usage.is_object() {
            return;
        }
        if let Some(input) = usage["input_tokens"].as_u64() {
            self.usage.input_tokens = input;
        }
        if let Some(output) = usage["output_tokens"].as_u64() {
            self.usage.output_tokens = output;
        }
        if let Some(cache_read) = usage["cache_read_input_tokens"].as_u64() {
            self.usage.cache_read_tokens = cache_read;
        }
        if let Some(cache_write) = usage["cache_creation_input_tokens"].as_u64() {
            self.usage.cache_write_tokens = cache_write;
        }
    }
}

/// Payload'ın `index` alanını canonical `usize`a çevirir; eksikse 0.
fn block_index(payload: &serde_json::Value) -> usize {
    payload["index"]
        .as_u64()
        .and_then(|value| usize::try_from(value).ok())
        .unwrap_or(0)
}

/// SSE içi `error` olayı → taksonomi eşlemesi.
///
/// Anthropic hata tipleri: `invalid_request_error`, `authentication_error`,
/// `permission_error`, `not_found_error`, `rate_limit_error`,
/// `api_error`, `overloaded_error`. Bilinmeyen tipler [`ProviderError::Server`]'a
/// düşer.
#[must_use]
pub fn error_from_payload(payload: &serde_json::Value) -> ProviderError {
    let error = &payload["error"];
    let message = error["message"]
        .as_str()
        .unwrap_or("bilinmeyen akış hatası")
        .to_string();
    match error["type"].as_str() {
        Some("rate_limit_error") => ProviderError::RateLimited {
            message,
            retry_after: None,
        },
        Some("authentication_error" | "permission_error" | "billing_error") => {
            ProviderError::Auth { message }
        }
        Some("invalid_request_error" | "not_found_error") => {
            ProviderError::InvalidRequest { message }
        }
        Some("request_too_large") => ProviderError::InvalidRequest {
            message: format!("istek çok büyük: {message}"),
        },
        Some("timeout_error") => ProviderError::Network { message },
        _ => ProviderError::Server {
            message,
            status: None,
        },
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use std::collections::BTreeMap;

    use serde_json::json;

    use super::*;

    /// Metin + parçalı tool çağrısı + usage'lı kapanış içeren örnek akış.
    const SSE_SAMPLE: &str = concat!(
        r#"event: message_start"#,
        "\n",
        r#"data: {"type":"message_start","message":{"model":"claude-sonnet-4-6","usage":{"input_tokens":12,"cache_read_input_tokens":4}}}"#,
        "\n\n",
        r#"event: content_block_start"#,
        "\n",
        r#"data: {"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}"#,
        "\n\n",
        r#"event: content_block_delta"#,
        "\n",
        r#"data: {"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"He"}}"#,
        "\n\n",
        r#"event: content_block_delta"#,
        "\n",
        r#"data: {"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"llo"}}"#,
        "\n\n",
        r#"event: content_block_start"#,
        "\n",
        r#"data: {"type":"content_block_start","index":1,"content_block":{"type":"tool_use","id":"toolu_1","name":"get_weather"}}"#,
        "\n\n",
        r#"event: content_block_delta"#,
        "\n",
        r#"data: {"type":"content_block_delta","index":1,"delta":{"type":"input_json_delta","partial_json":"{\"ci"}}"#,
        "\n\n",
        r#"event: content_block_delta"#,
        "\n",
        r#"data: {"type":"content_block_delta","index":1,"delta":{"type":"input_json_delta","partial_json":"ty\":\"Paris\"}"}}"#,
        "\n\n",
        r#"event: ping"#,
        "\n",
        r#"data: {"type":"ping"}"#,
        "\n\n",
        r#"event: message_delta"#,
        "\n",
        r#"data: {"type":"message_delta","delta":{"stop_reason":"tool_use"},"usage":{"output_tokens":5}}"#,
        "\n\n",
        r#"event: message_stop"#,
        "\n",
        r#"data: {"type":"message_stop"}"#,
        "\n\n",
    );

    fn expected_sample_events() -> Vec<StreamEvent> {
        vec![
            StreamEvent::Start {
                model: Some("claude-sonnet-4-6".to_string()),
            },
            StreamEvent::TextDelta {
                delta: "He".to_string(),
            },
            StreamEvent::TextDelta {
                delta: "llo".to_string(),
            },
            StreamEvent::ToolCallDelta {
                index: 1,
                id: Some("toolu_1".to_string()),
                name: Some("get_weather".to_string()),
                arguments_fragment: None,
            },
            StreamEvent::ToolCallDelta {
                index: 1,
                id: None,
                name: None,
                arguments_fragment: Some("{\"ci".to_string()),
            },
            StreamEvent::ToolCallDelta {
                index: 1,
                id: None,
                name: None,
                arguments_fragment: Some("ty\":\"Paris\"}".to_string()),
            },
            StreamEvent::Finish {
                usage: Usage {
                    input_tokens: 12,
                    output_tokens: 5,
                    cache_read_tokens: 4,
                    ..Usage::default()
                },
                stop_reason: StopReason::ToolCalls,
            },
        ]
    }

    fn collect_all(body: &str) -> Vec<StreamEvent> {
        let mut normalizer = AnthropicStreamNormalizer::new();
        let mut events = normalizer.feed(body.as_bytes()).unwrap();
        events.extend(normalizer.finish().unwrap());
        events
    }

    #[test]
    fn normalizes_full_stream_in_order() {
        assert_eq!(collect_all(SSE_SAMPLE), expected_sample_events());
    }

    #[test]
    fn tolerates_chunk_boundary_splits() {
        let mut normalizer = AnthropicStreamNormalizer::new();
        let mut events = Vec::new();
        for chunk in SSE_SAMPLE.as_bytes().chunks(7) {
            events.extend(normalizer.feed(chunk).unwrap());
        }
        events.extend(normalizer.finish().unwrap());
        assert_eq!(events, expected_sample_events());
    }

    #[test]
    fn tool_use_json_fragments_concatenate_by_index() {
        // Sözleşme: aynı index'i taşıyan ToolCallDelta parçaları birleşir
        // (id/name ilk görülenden, argümanlar eklenerek). Birleştirme sonucu
        // geçerli JSON olmalıdır.
        let events = collect_all(SSE_SAMPLE);
        let mut fragments: BTreeMap<usize, String> = BTreeMap::new();
        let mut names: BTreeMap<usize, String> = BTreeMap::new();
        for event in &events {
            if let StreamEvent::ToolCallDelta {
                index,
                name,
                arguments_fragment,
                ..
            } = event
            {
                if let Some(name) = name {
                    names.entry(*index).or_insert_with(|| name.clone());
                }
                if let Some(fragment) = arguments_fragment {
                    fragments.entry(*index).or_default().push_str(fragment);
                }
            }
        }
        let arguments = fragments.get(&1).unwrap();
        let parsed: serde_json::Value = serde_json::from_str(arguments).unwrap();
        assert_eq!(parsed, json!({ "city": "Paris" }));
        assert_eq!(names.get(&1).map(String::as_str), Some("get_weather"));
    }

    #[test]
    fn thinking_delta_yields_reasoning_events() {
        let body = concat!(
            r#"data: {"type":"message_start","message":{"model":"m","usage":{"input_tokens":1}}}"#,
            "\n\n",
            r#"data: {"type":"content_block_start","index":0,"content_block":{"type":"thinking","thinking":""}}"#,
            "\n\n",
            r#"data: {"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":"düşünüyorum"}}"#,
            "\n\n",
            r#"data: {"type":"content_block_delta","index":0,"delta":{"type":"signature_delta","signature":"sig"}}"#,
            "\n\n",
            r#"data: {"type":"content_block_delta","index":1,"delta":{"type":"text_delta","text":"cevap"}}"#,
            "\n\n",
            r#"data: {"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{"output_tokens":3}}"#,
            "\n\n",
            r#"data: {"type":"message_stop"}"#,
            "\n\n",
        );
        let events = collect_all(body);
        assert_eq!(
            events,
            vec![
                StreamEvent::Start {
                    model: Some("m".to_string())
                },
                StreamEvent::ReasoningDelta {
                    delta: "düşünüyorum".to_string()
                },
                StreamEvent::TextDelta {
                    delta: "cevap".to_string()
                },
                StreamEvent::Finish {
                    usage: Usage {
                        input_tokens: 1,
                        output_tokens: 3,
                        ..Usage::default()
                    },
                    stop_reason: StopReason::Stop
                },
            ]
        );
    }

    #[test]
    fn empty_text_and_empty_fragments_produce_no_events() {
        let body = concat!(
            r#"data: {"type":"message_start","message":{"model":"m"}}"#,
            "\n\n",
            r#"data: {"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":""}}"#,
            "\n\n",
            r#"data: {"type":"message_stop"}"#,
            "\n\n",
        );
        let events = collect_all(body);
        assert_eq!(events.len(), 2, "yalnız Start + Finish olmalı");
    }

    #[test]
    fn tolerates_keepalives_and_crlf_between_payloads() {
        let sample = SSE_SAMPLE.replace("\n\n", "\r\n\r\n");
        let body = format!(": keepalive\r\n\r\n{sample}: ping\r\n\r\n");
        assert_eq!(collect_all(&body), expected_sample_events());
    }

    #[test]
    fn stream_end_without_message_stop_still_finishes() {
        // message_stop görmeden EOF: tolerant kapanış — Finish yine tam
        // bir kez yayınlanır.
        let body = concat!(
            r#"data: {"type":"message_start","message":{"model":"m"}}"#,
            "\n\n",
            r#"data: {"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"kesildi"}}"#,
            "\n\n",
        );
        let events = collect_all(body);
        let last = events.last().unwrap();
        assert!(matches!(
            last,
            StreamEvent::Finish {
                stop_reason: StopReason::Stop,
                ..
            }
        ));
        assert_eq!(events.len(), 3);
    }

    #[test]
    fn stream_without_any_payload_is_degraded_error() {
        let mut normalizer = AnthropicStreamNormalizer::new();
        normalizer.feed(b": ping\n\n").unwrap();
        let err = normalizer.finish().unwrap_err();
        match err {
            ProviderError::Server { message, .. } => {
                assert!(message.contains("message_start"));
            }
            other => panic!("beklenmeyen hata: {other:?}"),
        }
    }

    #[test]
    fn keepalive_flood_before_first_payload_is_degraded() {
        let mut normalizer = AnthropicStreamNormalizer::new();
        // Anthropic ping'i payload'dır (payload_frames sayılır); boş çerçeve
        // yığını:
        for _ in 0..(DEGRADED_KEEPALIVE_LIMIT - 1) {
            assert!(normalizer.feed(b"data: \n\n").is_ok());
        }
        let err = normalizer.feed(b"data: \n\n").unwrap_err();
        assert!(matches!(err, ProviderError::Server { .. }));
    }

    #[test]
    fn errors_on_non_json_data() {
        let mut normalizer = AnthropicStreamNormalizer::new();
        let err = normalizer
            .feed(b"data: gateway maintenance page\n\n")
            .unwrap_err();
        match err {
            ProviderError::Server { message, .. } => assert!(message.contains("JSON")),
            other => panic!("beklenmeyen hata: {other:?}"),
        }
    }

    #[test]
    fn error_event_maps_to_taxonomy() {
        let rate = error_from_payload(
            &json!({ "type": "error", "error": { "type": "rate_limit_error", "message": "yavaşla" } }),
        );
        assert!(matches!(rate, ProviderError::RateLimited { .. }));

        let auth = error_from_payload(
            &json!({ "type": "error", "error": { "type": "authentication_error", "message": "anahtar" } }),
        );
        assert!(matches!(auth, ProviderError::Auth { .. }));

        let server = error_from_payload(
            &json!({ "type": "error", "error": { "type": "overloaded_error", "message": "yoğun" } }),
        );
        assert!(matches!(server, ProviderError::Server { .. }));

        let unknown = error_from_payload(&json!({ "type": "error" }));
        assert!(matches!(unknown, ProviderError::Server { .. }));
    }

    #[test]
    fn message_delta_rewrites_stop_reason_and_output_tokens() {
        // Birden çok message_delta: son değer kazanır.
        let body = concat!(
            r#"data: {"type":"message_start","message":{"model":"m","usage":{"input_tokens":2}}}"#,
            "\n\n",
            r#"data: {"type":"message_delta","delta":{"stop_reason":"max_tokens"},"usage":{"output_tokens":9}}"#,
            "\n\n",
            r#"data: {"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{"output_tokens":11}}"#,
            "\n\n",
            r#"data: {"type":"message_stop"}"#,
            "\n\n",
        );
        let events = collect_all(body);
        assert_eq!(
            events.last().unwrap(),
            &StreamEvent::Finish {
                usage: Usage {
                    input_tokens: 2,
                    output_tokens: 11,
                    ..Usage::default()
                },
                stop_reason: StopReason::Stop
            }
        );
    }

    #[test]
    fn unknown_event_types_are_skipped_without_breaking_stream() {
        let body = concat!(
            r#"data: {"type":"message_start","message":{"model":"m"}}"#,
            "\n\n",
            r#"data: {"type":"tuhaf_gelecek_olayi","payload":{"x":1}}"#,
            "\n\n",
            r#"data: {"type":"message_stop"}"#,
            "\n\n",
        );
        let events = collect_all(body);
        assert_eq!(events.len(), 2);
    }
}
