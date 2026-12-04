//! SSE (Server-Sent Events) çerçeve çözücü + OpenAI chunk → `StreamEvent`
//! normalizasyonu (docs/04-provider-engine.md §6 sözleşmesi).
//!
//! **Karar — `eventsource-stream` yerine elle ayrıştırıcı:** Phase 1 sözleşmesi
//! üç spesifik davranış istiyor: (1) yalnız-keepalive akışın *degraded gateway*
//! olarak sınıflandırılması ve hataya düşmesi, (2) `[DONE]` öncesi/sonrası
//! usage biriktirme ve `Finish`'i **tam bir kez** yayma, (3) kesik çerçevenin
//! EOF'da tolerate edilmesi. Bu semantiği bir dış crate'in üstüne zorlamak
//! (frame akışını bize düşük seviyede bırakan bir soyutlamayla) sızıntıya açık;
//! ayrıca workspace dependency setine yeni bir crate eklemek istemedik. Elle
//! çözücü ~120 satırdır, contract testlerle tamamen kapatılabilir ve §6'daki
//! davranışları birebir uygular. Phase 2'de istenirse `from_sse` girişinin
//! arkasına eventsource-stream takılabilir (arayüz değişmez).

use serde_json::Value;

use crate::error::ProviderError;
use crate::types::{StopReason, StreamEvent, Usage};
use crate::wire;

/// Payload görmeyen akışta, art arda bu sayıda boş/yalnız-keepalive çerçeveden
/// sonra "degraded gateway" hatası üretilir (docs/04 §6 madde 2): bozuk
/// gateway'ler streaming isteğine yalnız keepalive döndürür; üst katman bu
/// rotada non-streaming'e düşmelidir. Payload geldikten sonra gelen keepalive'lar
/// yasaldır ve sayacı sıfırlar.
pub const DEGRADED_KEEPALIVE_LIMIT: u32 = 32;

/// OpenAI ailesinde akış sonlandırma sentinel'i.
const DONE_SENTINEL: &str = "[DONE]";

/// JSON-olmayan `data:` gövdesi için sabit hata mesajı
/// (docs/04 `provider_stream_non_json_data` parity; gövde içeriği mesaja
/// yazılmaz — secret sızıntı yasağı).
const NON_JSON_MESSAGE: &str = "provider akışı JSON-olmayan SSE verisi içeriyor";

/// Yalnızca keepalive/boş çerçeve içeren bozuk akış için sabit hata mesajı.
const DEGRADED_MESSAGE: &str =
    "degraded gateway: akışta payload yok (yalnızca boş SSE çerçeveleri)";

/// Çözülmüş tek SSE çerçevesi.
#[derive(Debug, Clone, PartialEq)]
pub enum SseFrame {
    /// `data:` alanlarının (çok satırlıysa `\n` ile birleşik) taşıdığı payload.
    Data(String),
    /// Payload'sız çerçeve (keepalive/boş satır çifti).
    Empty,
}

/// Bayt akışından SSE çerçevelerini çözen durum makinesi.
///
/// Standarta göre: `\n`, `\r\n` ve `\r` satır sonları; çift satır sonu çerçeve
/// sınırı; `:` ile başlayan satırlar yorum (keepalive); `event:`/`id:`/`retry:`
/// alanları payload'ı etkilemez. Çok satırlı `data:` alanları `\n` ile birleşir.
#[derive(Debug, Default)]
pub struct SseDecoder {
    buffer: Vec<u8>,
    data_lines: Vec<String>,
}

impl SseDecoder {
    /// Boş çözücü.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Yeni baytları besler; bu beslemeyle tamamlanan çerçeveleri sırayla döndürür.
    pub fn push(&mut self, chunk: &[u8]) -> Vec<SseFrame> {
        self.buffer.extend_from_slice(chunk);
        let mut frames = Vec::new();
        while let Some((line, consumed)) = next_line(&self.buffer) {
            self.buffer.drain(..consumed);
            if let Some(frame) = self.handle_line(&line) {
                frames.push(frame);
            }
        }
        frames
    }

    /// Akış sonunda kalan kesik (satır sonu/çerçeve sonu görmemiş) veriyi
    /// tolerate eder: tamamlanabilen her şey çerçeveye çevrilir.
    pub fn finish(&mut self) -> Vec<SseFrame> {
        let mut frames = Vec::new();
        if !self.buffer.is_empty() {
            let remainder = std::mem::take(&mut self.buffer);
            let line = String::from_utf8_lossy(&remainder).to_string();
            if let Some(frame) = self.handle_line(&line) {
                frames.push(frame);
            }
        }
        if !self.data_lines.is_empty() {
            let data = std::mem::take(&mut self.data_lines).join("\n");
            if !data.trim().is_empty() {
                frames.push(SseFrame::Data(data));
            }
        }
        frames
    }

    fn handle_line(&mut self, line: &str) -> Option<SseFrame> {
        if line.is_empty() {
            let data = std::mem::take(&mut self.data_lines).join("\n");
            return Some(if data.trim().is_empty() {
                SseFrame::Empty
            } else {
                SseFrame::Data(data)
            });
        }
        if line.starts_with(':') {
            // Yorum satırı: keepalive ping; payload'a dokunmaz.
            return None;
        }
        if let Some(rest) = line.strip_prefix("data:") {
            let payload = rest.strip_prefix(' ').unwrap_or(rest);
            self.data_lines.push(payload.to_string());
        }
        // event:/id:/retry:/bilinmeyen alanlar payload'ı etkilemez.
        None
    }
}

/// Buffered baytlardan sıradaki tam satırı (`\n` / `\r\n` / `\r`) çıkarır;
/// dönen ikinci değer tüketilen bayt sayısıdır.
fn next_line(buffer: &[u8]) -> Option<(String, usize)> {
    let position = buffer
        .iter()
        .position(|byte| *byte == b'\n' || *byte == b'\r')?;
    let consumed = if buffer[position] == b'\r' && buffer.get(position + 1) == Some(&b'\n') {
        position + 2
    } else {
        position + 1
    };
    let line = String::from_utf8_lossy(&buffer[..position]).to_string();
    Some((line, consumed))
}

/// OpenAI chunk akışını normalize edilmiş [`StreamEvent`] dizisine çeviren
/// durum makinesi. Bir akışta tam bir kez `Finish` yayınlar; usage'ı son
/// chunk'a kadar biriktirir; bozuk uçları (JSON-olmayan data, keepalive yığını)
/// [`ProviderError`] ile raporlar.
#[derive(Debug, Default)]
pub struct StreamNormalizer {
    decoder: SseDecoder,
    started: bool,
    usage: Usage,
    finish: Option<StopReason>,
    ended: bool,
    done: bool,
    empty_frames: u32,
    payload_frames: u32,
}

impl StreamNormalizer {
    /// Boş normalizatör.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// `[DONE]` sentinel'i görüldü mü? (transport pump'ı erken çıkış için okur.)
    #[must_use]
    pub fn is_done(&self) -> bool {
        self.done
    }

    /// Yeni baytları besler; üretilen olayları sırayla döndürür.
    ///
    /// # Hatalar
    /// - JSON-olmayan `data:` payload'ı → [`ProviderError::Server`]
    /// - payload görmeksizin [`DEGRADED_KEEPALIVE_LIMIT`] boş çerçeveyi aşmak →
    ///   [`ProviderError::Server`] (degraded gateway)
    pub fn feed(&mut self, chunk: &[u8]) -> Result<Vec<StreamEvent>, ProviderError> {
        let mut events = Vec::new();
        for frame in self.decoder.push(chunk) {
            self.absorb(frame, &mut events)?;
        }
        self.check_degraded()?;
        Ok(events)
    }

    /// Akış sonunu işler: kesik çerçeveyi tolerate eder ve `Finish`'i henüz
    /// yayınlanmadıysa yayınlar.
    ///
    /// # Hatalar
    /// Hiç payload gelmeden akış kapandıysa [`ProviderError::Server`] (degraded).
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
        if self.started && !self.ended {
            self.ended = true;
            events.push(StreamEvent::Finish {
                usage: self.usage,
                stop_reason: self.finish.unwrap_or(StopReason::Stop),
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
                let payload = data.trim();
                if payload == DONE_SENTINEL {
                    self.done = true;
                    self.emit_finish(events);
                    return Ok(());
                }
                let chunk: Value =
                    serde_json::from_str(payload).map_err(|_| ProviderError::Server {
                        message: NON_JSON_MESSAGE.to_string(),
                        status: None,
                    })?;
                if !self.started {
                    self.started = true;
                    events.push(StreamEvent::Start {
                        model: chunk["model"].as_str().map(str::to_string),
                    });
                }
                self.absorb_chunk(&chunk, events);
            }
        }
        Ok(())
    }

    fn absorb_chunk(&mut self, chunk: &Value, events: &mut Vec<StreamEvent>) {
        let Some(choices) = chunk["choices"].as_array() else {
            // usage-yalnız kapanış chunk'ı (stream_options.include_usage):
            // choices boş/eksik, yalnız usage taşır.
            self.absorb_usage(chunk);
            return;
        };
        if choices.is_empty() {
            self.absorb_usage(chunk);
            return;
        }
        for choice in choices {
            let delta = &choice["delta"];
            if let Some(text) = delta["content"].as_str()
                && !text.is_empty()
            {
                events.push(StreamEvent::TextDelta {
                    delta: text.to_string(),
                });
            }
            if let Some(calls) = delta["tool_calls"].as_array() {
                for (position, call) in calls.iter().enumerate() {
                    let index = call["index"]
                        .as_u64()
                        .and_then(|value| usize::try_from(value).ok())
                        .unwrap_or(position);
                    let id = call["id"]
                        .as_str()
                        .filter(|value| !value.is_empty())
                        .map(str::to_string);
                    let name = call["function"]["name"]
                        .as_str()
                        .filter(|value| !value.is_empty())
                        .map(str::to_string);
                    let arguments_fragment =
                        call["function"]["arguments"].as_str().map(str::to_string);
                    // Kural-dışı boş fragment (yalnız index taşıyan satır) olay üretmez.
                    if id.is_some() || name.is_some() || arguments_fragment.is_some() {
                        events.push(StreamEvent::ToolCallDelta {
                            index,
                            id,
                            name,
                            arguments_fragment,
                        });
                    }
                }
            }
            if let Some(reason) = choice["finish_reason"].as_str() {
                self.finish = Some(wire::stop_reason_from_wire(Some(reason)));
            }
        }
        self.absorb_usage(chunk);
    }

    fn absorb_usage(&mut self, chunk: &Value) {
        let usage = &chunk["usage"];
        if usage.is_object() {
            self.usage = wire::parse_usage(usage);
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use serde_json::json;

    use super::*;

    /// Metin + parçalı tool çağrısı + usage'lı kapanış içeren örnek akış.
    const SSE_SAMPLE: &str = concat!(
        r#"data: {"model":"gpt-4o-mini","choices":[{"index":0,"delta":{"role":"assistant"},"finish_reason":null}]}"#,
        "\n\n",
        r#"data: {"model":"gpt-4o-mini","choices":[{"index":0,"delta":{"content":"He"},"finish_reason":null}]}"#,
        "\n\n",
        r#"data: {"model":"gpt-4o-mini","choices":[{"index":0,"delta":{"content":"llo"},"finish_reason":null}]}"#,
        "\n\n",
        r#"data: {"model":"gpt-4o-mini","choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"id":"call_1","type":"function","function":{"name":"get_weather","arguments":""}}]},"finish_reason":null}]}"#,
        "\n\n",
        r#"data: {"model":"gpt-4o-mini","choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"function":{"arguments":"{\"city\":"}}]},"finish_reason":null}]}"#,
        "\n\n",
        r#"data: {"model":"gpt-4o-mini","choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"function":{"arguments":"\"Paris\"}"}}]},"finish_reason":null}]}"#,
        "\n\n",
        r#"data: {"model":"gpt-4o-mini","choices":[{"index":0,"delta":{},"finish_reason":"tool_calls"}]}"#,
        "\n\n",
        r#"data: {"model":"gpt-4o-mini","choices":[],"usage":{"prompt_tokens":12,"completion_tokens":5,"completion_tokens_details":{"reasoning_tokens":1},"prompt_tokens_details":{"cached_tokens":4}}}"#,
        "\n\n",
        "data: [DONE]\n\n",
    );

    fn expected_sample_events() -> Vec<StreamEvent> {
        vec![
            StreamEvent::Start {
                model: Some("gpt-4o-mini".to_string()),
            },
            StreamEvent::TextDelta {
                delta: "He".to_string(),
            },
            StreamEvent::TextDelta {
                delta: "llo".to_string(),
            },
            StreamEvent::ToolCallDelta {
                index: 0,
                id: Some("call_1".to_string()),
                name: Some("get_weather".to_string()),
                arguments_fragment: Some(String::new()),
            },
            StreamEvent::ToolCallDelta {
                index: 0,
                id: None,
                name: None,
                arguments_fragment: Some("{\"city\":".to_string()),
            },
            StreamEvent::ToolCallDelta {
                index: 0,
                id: None,
                name: None,
                arguments_fragment: Some("\"Paris\"}".to_string()),
            },
            StreamEvent::Finish {
                usage: Usage {
                    input_tokens: 12,
                    output_tokens: 5,
                    reasoning_tokens: 1,
                    cache_read_tokens: 4,
                    cache_write_tokens: 0,
                },
                stop_reason: StopReason::ToolCalls,
            },
        ]
    }

    #[test]
    fn normalizes_full_stream_in_order() {
        let mut normalizer = StreamNormalizer::new();
        let mut events = normalizer.feed(SSE_SAMPLE.as_bytes()).unwrap();
        events.extend(normalizer.finish().unwrap());
        assert_eq!(events, expected_sample_events());
        assert!(normalizer.is_done());
    }

    #[test]
    fn tolerates_chunk_boundary_splits() {
        let bytes = SSE_SAMPLE.as_bytes();
        let mut normalizer = StreamNormalizer::new();
        let mut events = Vec::new();
        for chunk in bytes.chunks(7) {
            events.extend(normalizer.feed(chunk).unwrap());
        }
        events.extend(normalizer.finish().unwrap());
        assert_eq!(events, expected_sample_events());
    }

    #[test]
    fn tolerates_keepalives_between_payloads() {
        let sample = ": ping\n\ndata: \n\n".repeat(3) + SSE_SAMPLE + ": ping\n\n";
        let mut normalizer = StreamNormalizer::new();
        let mut events = normalizer.feed(sample.as_bytes()).unwrap();
        events.extend(normalizer.finish().unwrap());
        assert_eq!(events, expected_sample_events());
    }

    #[test]
    fn tolerates_crlf_and_multiline_data() {
        // Çok satırlı data alanı standart gereği \n ile birleşir; devam satırları
        // da "data:" öneki taşır. CRLF satır sonları normalize edilir.
        let body = concat!(
            "data: {\"model\":\"m\",\r\n",
            "data:  \"choices\":[]}\r\n",
            "\r\n",
            "data: [DONE]\r\n",
            "\r\n",
        );
        let mut normalizer = StreamNormalizer::new();
        let mut events = normalizer.feed(body.as_bytes()).unwrap();
        events.extend(normalizer.finish().unwrap());
        assert_eq!(
            events,
            vec![
                StreamEvent::Start {
                    model: Some("m".to_string())
                },
                StreamEvent::Finish {
                    usage: Usage::default(),
                    stop_reason: StopReason::Stop
                },
            ]
        );
    }

    #[test]
    fn flags_degraded_gateway_on_keepalive_flood() {
        let mut normalizer = StreamNormalizer::new();
        let keepalive = "data: \n\n";
        // Sınırın altında hata yok; sınırı aşan ilk beslemede hata.
        for _ in 0..(DEGRADED_KEEPALIVE_LIMIT - 1) {
            assert!(normalizer.feed(keepalive.as_bytes()).is_ok());
        }
        let err = normalizer.feed(keepalive.as_bytes()).unwrap_err();
        match err {
            ProviderError::Server { message, .. } => {
                assert!(message.contains("degraded gateway"));
            }
            other => panic!("beklenmeyen hata: {other:?}"),
        }
    }

    #[test]
    fn errors_when_stream_ends_without_any_payload() {
        let mut normalizer = StreamNormalizer::new();
        assert!(normalizer.feed(b": ping\n\n").is_ok());
        let err = normalizer.finish().unwrap_err();
        assert!(matches!(err, ProviderError::Server { .. }));
    }

    #[test]
    fn errors_on_non_json_data() {
        let mut normalizer = StreamNormalizer::new();
        let err = normalizer.feed(b"data: hello world\n\n").unwrap_err();
        match err {
            ProviderError::Server { message, .. } => assert!(message.contains("JSON")),
            other => panic!("beklenmeyen hata: {other:?}"),
        }
    }

    #[test]
    fn tolerates_truncated_final_frame_and_closes_at_eof() {
        // Son çerçeve satır sonu görmüyor: feed boş döner, finish() tamamlar.
        let body = concat!(
            r#"data: {"model":"m","choices":[{"index":0,"delta":{"content":"x"},"finish_reason":null}]}"#,
            "\n\n",
            r#"data: {"model":"m","choices":[{"index":0,"delta":{"content":"y"},"finish_reason":"stop"}]}"#,
        );
        let mut normalizer = StreamNormalizer::new();
        let first = normalizer.feed(body.as_bytes()).unwrap();
        assert_eq!(first.len(), 2); // Start + ilk TextDelta
        let rest = normalizer.finish().unwrap();
        assert_eq!(
            rest,
            vec![
                StreamEvent::TextDelta {
                    delta: "y".to_string()
                },
                StreamEvent::Finish {
                    usage: Usage::default(),
                    stop_reason: StopReason::Stop
                },
            ]
        );
    }

    #[test]
    fn closes_without_done_sentinel() {
        let body = r#"data: {"model":"m","choices":[{"index":0,"delta":{"content":"s"},"finish_reason":"stop"}]}"#;
        let mut normalizer = StreamNormalizer::new();
        let mut events = normalizer.feed(body.as_bytes()).unwrap();
        events.extend(normalizer.finish().unwrap());
        assert_eq!(
            events,
            vec![
                StreamEvent::Start {
                    model: Some("m".to_string())
                },
                StreamEvent::TextDelta {
                    delta: "s".to_string()
                },
                StreamEvent::Finish {
                    usage: Usage::default(),
                    stop_reason: StopReason::Stop
                },
            ]
        );
    }

    #[test]
    fn usage_chunk_lands_before_finish() {
        // finish_reason ayrı chunk'ta, usage son chunk'ta, [DONE] en sonda.
        let body = concat!(
            r#"data: {"model":"m","choices":[{"index":0,"delta":{"content":"z"},"finish_reason":"stop"}]}"#,
            "\n\n",
            r#"data: {"model":"m","choices":[],"usage":{"prompt_tokens":9,"completion_tokens":1}}"#,
            "\n\n",
            "data: [DONE]\n\n",
        );
        let mut normalizer = StreamNormalizer::new();
        let mut events = normalizer.feed(body.as_bytes()).unwrap();
        events.extend(normalizer.finish().unwrap());
        let last = events.last().unwrap();
        assert!(matches!(
            last,
            StreamEvent::Finish {
                usage: Usage {
                    input_tokens: 9,
                    ..
                },
                stop_reason: StopReason::Stop
            }
        ));
    }

    #[test]
    fn start_carries_optional_model_when_absent() {
        let mut normalizer = StreamNormalizer::new();
        let body = format!(
            "data: {}\n\ndata: [DONE]\n\n",
            json!({ "choices": [{ "delta": {}, "finish_reason": "stop" }] })
        );
        let mut events = normalizer.feed(body.as_bytes()).unwrap();
        events.extend(normalizer.finish().unwrap());
        assert_eq!(
            events,
            vec![
                StreamEvent::Start { model: None },
                StreamEvent::Finish {
                    usage: Usage::default(),
                    stop_reason: StopReason::Stop
                },
            ]
        );
    }

    #[test]
    fn decoder_skips_event_id_retry_fields() {
        let mut decoder = SseDecoder::new();
        let frames = decoder
            .push(b"event: message\nid: 42\nretry: 100\ndata: {\"x\":1}\n\ndata: [DONE]\n\n");
        assert_eq!(
            frames,
            vec![
                SseFrame::Data("{\"x\":1}".to_string()),
                SseFrame::Data("[DONE]".to_string())
            ]
        );
    }

    #[test]
    fn decoder_ignores_comment_only_frames() {
        let mut decoder = SseDecoder::new();
        let frames = decoder.push(b": keepalive\n\n");
        assert_eq!(frames, vec![SseFrame::Empty]);
    }

    #[test]
    fn tool_call_indexes_fall_back_to_position() {
        let mut normalizer = StreamNormalizer::new();
        let body = format!(
            "data: {}\n\n",
            json!({
                "model": "m",
                "choices": [{
                    "delta": { "tool_calls": [
                        { "id": "c1", "function": { "name": "f", "arguments": "{}" } },
                        { "id": "c2", "function": { "name": "g", "arguments": "{}" } }
                    ]},
                    "finish_reason": "tool_calls"
                }]
            })
        );
        let mut events = normalizer.feed(body.as_bytes()).unwrap();
        events.extend(normalizer.finish().unwrap());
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
    fn skips_unrecognized_delta_shapes_without_breaking_stream() {
        // content dizisi (bilinmeyen biçim) → olay üretilmez, akış bozulmaz.
        let mut normalizer = StreamNormalizer::new();
        let body = format!(
            "data: {}\n\ndata: [DONE]\n\n",
            json!({
                "model": "m",
                "choices": [{
                    "delta": { "content": [{ "type": "text", "text": "parça" }] },
                    "finish_reason": null
                }]
            })
        );
        let mut events = normalizer.feed(body.as_bytes()).unwrap();
        events.extend(normalizer.finish().unwrap());
        assert!(events.iter().all(|event| matches!(
            event,
            StreamEvent::Start { .. } | StreamEvent::Finish { .. }
        )));
    }
}
