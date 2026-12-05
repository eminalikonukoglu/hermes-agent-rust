//! Gemini `streamGenerateContent` SSE akışının normalize edilmiş
//! [`StreamEvent`] dizisine çevrilmesi (docs/04 §6: agent loop yalnızca tek
//! olay tipi tanır).
//!
//! Gemini SSE (`alt=sse`) OpenAI'dan farklıdır: `event:` alanı YOKTUR; her
//! `data:` satırı tek başına tam bir `GenerateContentResponse` JSON'u
//! taşır ve `[DONE]` sentinel'i kullanılmaz — akış, bağlantı kapandığında
//! biter. [`SseDecoder`] (compatible) bu biçimi doğrudan çözer.
//!
//! Eşleme:
//! - İlk payload → [`StreamEvent::Start`] (`modelVersion`)
//! - `parts[].text` (`thought:true` hariç) → [`StreamEvent::TextDelta`]
//! - `parts[].thought` → [`StreamEvent::ReasoningDelta`]
//! - `parts[].functionCall` → args parçası taşıyan
//!   [`StreamEvent::ToolCallDelta`] (Gemini id taşımaz; index sıralı atanır)
//! - `finishReason` → kapanış [`StopReason`]'u
//! - `usageMetadata` → kapanış [`Usage`]'ı (kümülatif; son değer kazanır)

use hermes_core::{StopReason, StreamEvent, Usage};

use hermes_provider_compatible::error::ProviderError;
use hermes_provider_compatible::sse::{DEGRADED_KEEPALIVE_LIMIT, SseDecoder, SseFrame};

/// JSON-olmayan `data:` gövdesi için sabit hata mesajı (compatible paritesi;
/// gövde içeriği mesaja yazılmaz — secret sızıntı yasağı).
const NON_JSON_MESSAGE: &str = "provider akışı JSON-olmayan SSE verisi içeriyor";

/// Yalnızca keepalive/boş çerçeve içeren bozuk akış için sabit hata mesajı.
const DEGRADED_MESSAGE: &str =
    "degraded gateway: akışta payload yok (yalnızca boş SSE çerçeveleri)";

/// Gemini SSE akışını normalize eden durum makinesi.
///
/// Bir akışta tam bir kez `Finish` yayınlar (bağlantı kapanışında); usage'ı
/// payload'ların taşıdığı kümülatif `usageMetadata` değerlerinden izler.
#[derive(Debug, Default)]
pub struct GeminiStreamNormalizer {
    decoder: SseDecoder,
    started: bool,
    finished: bool,
    usage: Usage,
    stop_reason: Option<StopReason>,
    /// Akışta functionCall part'ı görüldü mü? (kapanışta Stop→ToolCalls
    /// yükseltmesi için — docs/04 §11 normalizasyon invariant'ı)
    saw_tool_call: bool,
    /// Sıradaki functionCall part'ının canonical tool-call index'i
    /// (Gemini id taşımaz; parçalar bu index üzerinden birleşir).
    next_call_index: usize,
    empty_frames: u32,
    payload_frames: u32,
}

impl GeminiStreamNormalizer {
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
                stop_reason: crate::wire::promote_tool_stop(
                    self.stop_reason.unwrap_or(StopReason::Stop),
                    self.saw_tool_call,
                ),
            });
        }
    }

    fn absorb(
        &mut self,
        frame: SseFrame,
        events: &mut Vec<StreamEvent>,
    ) -> Result<(), ProviderError> {
        match frame {
            SseFrame::Empty => self.empty_frames += 1,
            SseFrame::Data(data) => {
                self.payload_frames += 1;
                self.empty_frames = 0;
                let payload: serde_json::Value =
                    serde_json::from_str(data.trim()).map_err(|_| ProviderError::Server {
                        message: NON_JSON_MESSAGE.to_string(),
                        status: None,
                    })?;
                self.absorb_payload(&payload, events);
            }
        }
        Ok(())
    }

    fn absorb_payload(&mut self, payload: &serde_json::Value, events: &mut Vec<StreamEvent>) {
        if !self.started {
            self.started = true;
            events.push(StreamEvent::Start {
                model: payload["modelVersion"].as_str().map(str::to_string),
            });
        }

        if let Some(parts) = payload["candidates"]
            .as_array()
            .and_then(|candidates| candidates.first())
            .map(|candidate| &candidate["content"]["parts"])
        {
            self.absorb_parts(parts, events);
        }

        if let Some(reason) = payload["candidates"]
            .as_array()
            .and_then(|candidates| candidates.first())
            .and_then(|candidate| candidate["finishReason"].as_str())
        {
            self.stop_reason = Some(crate::wire::stop_reason_from_wire(Some(reason)));
        }

        self.absorb_usage(&payload["usageMetadata"]);
    }

    /// Bir payload'ın parts dizisini olaylara çevirir.
    fn absorb_parts(&mut self, parts: &serde_json::Value, events: &mut Vec<StreamEvent>) {
        let Some(parts) = parts.as_array() else {
            return;
        };
        for part in parts {
            if let Some(call) = part["functionCall"].as_object() {
                self.saw_tool_call = true;
                let name = call
                    .get("name")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or_default();
                let fragment = call
                    .get("args")
                    .map(|args| serde_json::to_string(args).unwrap_or_else(|_| "{}".to_string()))
                    .unwrap_or_else(|| "{}".to_string());
                events.push(StreamEvent::ToolCallDelta {
                    index: self.next_call_index,
                    id: None,
                    name: if name.is_empty() {
                        None
                    } else {
                        Some(name.to_string())
                    },
                    arguments_fragment: Some(fragment),
                });
                self.next_call_index += 1;
            } else if let Some(text) = part["text"].as_str()
                && !text.is_empty()
            {
                if part["thought"].as_bool() == Some(true) {
                    events.push(StreamEvent::ReasoningDelta {
                        delta: text.to_string(),
                    });
                } else {
                    events.push(StreamEvent::TextDelta {
                        delta: text.to_string(),
                    });
                }
            }
        }
    }

    /// usage biriktirme: Gemini payload'ları KÜMÜLATİF `usageMetadata`
    /// taşır; her alan son yazılanla güncellenir (kapanışta toplam oturur).
    fn absorb_usage(&mut self, usage: &serde_json::Value) {
        if !usage.is_object() {
            return;
        }
        if let Some(input) = usage["promptTokenCount"].as_u64() {
            self.usage.input_tokens = input;
        }
        if let Some(output) = usage["candidatesTokenCount"].as_u64() {
            self.usage.output_tokens = output;
        }
        if let Some(reasoning) = usage["thoughtsTokenCount"].as_u64() {
            self.usage.reasoning_tokens = reasoning;
        }
        if let Some(cache_read) = usage["cachedContentTokenCount"].as_u64() {
            self.usage.cache_read_tokens = cache_read;
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use std::collections::BTreeMap;

    use serde_json::json;

    use super::*;

    /// Metin + parçalı functionCall + usage'lı kapanış içeren örnek akış
    /// (`event:` alanı yoktur; her data satırı tam bir yanıttır).
    const SSE_SAMPLE: &str = concat!(
        r#"data: {"modelVersion":"gemini-3.8-flash","candidates":[{"content":{"role":"model","parts":[{"text":"He"}]},"index":0}],"usageMetadata":{"promptTokenCount":12}}"#,
        "\n\n",
        r#"data: {"candidates":[{"content":{"role":"model","parts":[{"text":"llo"}]},"index":0}],"usageMetadata":{"promptTokenCount":12,"candidatesTokenCount":2}}"#,
        "\n\n",
        r#"data: {"candidates":[{"content":{"role":"model","parts":[{"functionCall":{"name":"get_weather","args":{"city":"Par"}}}]},"index":0}]}"#,
        "\n\n",
        r#"data: {"candidates":[{"content":{"role":"model","parts":[{"functionCall":{"name":"get_weather","args":{"city":"Paris","unit":"c"}}}]},"index":0}],"usageMetadata":{"promptTokenCount":12,"candidatesTokenCount":5,"thoughtsTokenCount":1}}"#,
        "\n\n",
        r#"data: {"candidates":[{"content":{"role":"model","parts":[]},"finishReason":"STOP","index":0}],"usageMetadata":{"promptTokenCount":12,"candidatesTokenCount":5}}"#,
        "\n\n",
    );

    fn expected_sample_events() -> Vec<StreamEvent> {
        vec![
            StreamEvent::Start {
                model: Some("gemini-3.8-flash".to_string()),
            },
            StreamEvent::TextDelta {
                delta: "He".to_string(),
            },
            StreamEvent::TextDelta {
                delta: "llo".to_string(),
            },
            StreamEvent::ToolCallDelta {
                index: 0,
                id: None,
                name: Some("get_weather".to_string()),
                arguments_fragment: Some("{\"city\":\"Par\"}".to_string()),
            },
            StreamEvent::ToolCallDelta {
                index: 1,
                id: None,
                name: Some("get_weather".to_string()),
                arguments_fragment: Some("{\"city\":\"Paris\",\"unit\":\"c\"}".to_string()),
            },
            StreamEvent::Finish {
                usage: Usage {
                    input_tokens: 12,
                    output_tokens: 5,
                    reasoning_tokens: 1,
                    ..Usage::default()
                },
                // functionCall part'ları görüldü → ToolCalls'a yükseltilir.
                stop_reason: StopReason::ToolCalls,
            },
        ]
    }

    fn collect_all(body: &str) -> Vec<StreamEvent> {
        let mut normalizer = GeminiStreamNormalizer::new();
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
        let mut normalizer = GeminiStreamNormalizer::new();
        let mut events = Vec::new();
        for chunk in SSE_SAMPLE.as_bytes().chunks(7) {
            events.extend(normalizer.feed(chunk).unwrap());
        }
        events.extend(normalizer.finish().unwrap());
        assert_eq!(events, expected_sample_events());
    }

    #[test]
    fn function_call_args_fragments_are_valid_json_objects() {
        // Sözleşme testi: her functionCall part'ı args'ını tam JSON
        // nesnesi metni olarak taşır (Gemini parçalı args göndermez);
        // birleştiren taraf aynı index'i bekleyerek birleştirebilir.
        let events = collect_all(SSE_SAMPLE);
        let mut fragments: BTreeMap<usize, String> = BTreeMap::new();
        let mut names: BTreeMap<usize, String> = BTreeMap::new();
        for event in &events {
            if let StreamEvent::ToolCallDelta {
                index,
                name,
                arguments_fragment: Some(fragment),
                ..
            } = event
            {
                if let Some(name) = name {
                    names.entry(*index).or_insert_with(|| name.clone());
                }
                fragments.entry(*index).or_default().push_str(fragment);
            }
        }
        let parsed: serde_json::Value = serde_json::from_str(&fragments[&1]).unwrap();
        assert_eq!(parsed, json!({ "city": "Paris", "unit": "c" }));
        assert_eq!(names.get(&0).map(String::as_str), Some("get_weather"));
    }

    #[test]
    fn sequential_function_calls_get_sequential_indexes() {
        let body = concat!(
            r#"data: {"candidates":[{"content":{"parts":[{"functionCall":{"name":"a","args":{}}},{"functionCall":{"name":"b","args":{}}}]},"finishReason":"STOP"}]}"#,
            "\n\n",
        );
        let events = collect_all(body);
        let indexes: Vec<usize> = events
            .iter()
            .filter_map(|event| match event {
                StreamEvent::ToolCallDelta { index, .. } => Some(*index),
                _ => None,
            })
            .collect();
        assert_eq!(indexes, vec![0, 1]);
    }

    #[test]
    fn thought_parts_yield_reasoning_deltas() {
        let body = concat!(
            r#"data: {"modelVersion":"m","candidates":[{"content":{"parts":[{"text":"düşünüyorum","thought":true},{"text":"cevap"}]},"finishReason":"STOP"}]}"#,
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
                    usage: Usage::default(),
                    stop_reason: StopReason::Stop
                },
            ]
        );
    }

    #[test]
    fn finish_reason_flows_into_final_event() {
        let body = concat!(
            r#"data: {"candidates":[{"content":{"parts":[{"text":"x"}]},"finishReason":"MAX_TOKENS"}],"usageMetadata":{"promptTokenCount":3,"candidatesTokenCount":1}}"#,
            "\n\n",
        );
        let events = collect_all(body);
        assert_eq!(
            events.last().unwrap(),
            &StreamEvent::Finish {
                usage: Usage {
                    input_tokens: 3,
                    output_tokens: 1,
                    ..Usage::default()
                },
                stop_reason: StopReason::Length
            }
        );
    }

    #[test]
    fn safety_finish_reason_maps_to_content_filter() {
        let body = concat!(
            r#"data: {"candidates":[{"content":{"parts":[]},"finishReason":"SAFETY"}]}"#,
            "\n\n",
        );
        let events = collect_all(body);
        assert!(matches!(
            events.last().unwrap(),
            StreamEvent::Finish {
                stop_reason: StopReason::ContentFilter,
                ..
            }
        ));
    }

    #[test]
    fn tolerates_keepalives_and_crlf_between_payloads() {
        let sample = SSE_SAMPLE.replace("\n\n", "\r\n\r\n");
        let body = format!(": keepalive\r\n\r\n{sample}: ping\r\n\r\n");
        assert_eq!(collect_all(&body), expected_sample_events());
    }

    #[test]
    fn stream_without_any_payload_is_degraded_error() {
        let mut normalizer = GeminiStreamNormalizer::new();
        normalizer.feed(b": ping\n\n").unwrap();
        let err = normalizer.finish().unwrap_err();
        assert!(matches!(err, ProviderError::Server { .. }));
    }

    #[test]
    fn keepalive_flood_before_first_payload_is_degraded() {
        let mut normalizer = GeminiStreamNormalizer::new();
        let keepalive = b"data: \n\n";
        // Sınırın altında hata yok; sınırı aşan ilk beslemede hata.
        for _ in 0..(DEGRADED_KEEPALIVE_LIMIT - 1) {
            assert!(normalizer.feed(keepalive).is_ok());
        }
        let err = normalizer.feed(keepalive).unwrap_err();
        assert!(matches!(err, ProviderError::Server { .. }));
    }

    #[test]
    fn errors_on_non_json_data() {
        let mut normalizer = GeminiStreamNormalizer::new();
        let err = normalizer
            .feed(b"data: gateway maintenance page\n\n")
            .unwrap_err();
        match err {
            ProviderError::Server { message, .. } => assert!(message.contains("JSON")),
            other => panic!("beklenmeyen hata: {other:?}"),
        }
    }

    #[test]
    fn truncated_final_frame_is_tolerated_at_eof() {
        // Son çerçeve satır sonu görmüyor: feed boş döner, finish() tamamlar.
        let body = concat!(
            r#"data: {"candidates":[{"content":{"parts":[{"text":"x"}]},"finishReason":"STOP"}]}"#,
            "\n",
        );
        let mut normalizer = GeminiStreamNormalizer::new();
        let mut events = normalizer.feed(body.as_bytes()).unwrap();
        events.extend(normalizer.finish().unwrap());
        assert_eq!(events.len(), 3);
    }

    #[test]
    fn unknown_payload_shapes_do_not_break_stream() {
        let body = concat!(
            r#"data: {"candidates":[{"content":{"parts":[{"text":"ok"}]},"finishReason":"STOP"}]}"#,
            "\n\n",
            r#"data: {"tuhaf_gelecek_alan": true}"#,
            "\n\n",
        );
        let events = collect_all(body);
        assert!(events.iter().all(|event| matches!(
            event,
            StreamEvent::Start { .. } | StreamEvent::TextDelta { .. } | StreamEvent::Finish { .. }
        )));
    }
}
