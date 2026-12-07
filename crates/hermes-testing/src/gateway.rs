//! [`ModelGateway`] sahtesi: script'li yanıtlar + çağrı kaydı.
//!
//! `hermes-agent`'ın kendi test sahtesi (`tests/simple_turn.rs` →
//! `ScriptedGateway`) ile aynı sözleşmeyi crate yüzeyine taşır: yanıtlar
//! sırayla döner, script tükenirse deterministik hata verir (sessiz
//! yankı YOK — beklenmeyen çağrı test hatası olmalıdır). Stream scriptleri
//! sağlanmazsa `stream()` hata verir; sağlanırsa olay dizisi kutulanmış
//! [`EventStream`](hermes_core::EventStream) olarak aynen akar.

use std::collections::VecDeque;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use async_trait::async_trait;

use hermes_agent::ports::ModelGateway;
use hermes_core::{CompletionRequest, CompletionResponse, EventStream, StreamEvent};

use crate::lock_guard;

/// Script'li model gateway sahtesi.
///
/// - `complete`: hazırlanan yanıtları sırayla döner; her çağrının isteğini
///   kaydeder. Script bittiyse `Err` döner.
/// - `stream`: [`ScriptedModelGateway::with_stream_script`] ile yüklenen
///   olay dizilerini sırayla akar; script yoksa/bittiyse `Err` döner.
#[derive(Debug, Default)]
pub struct ScriptedModelGateway {
    responses: Mutex<VecDeque<CompletionResponse>>,
    stream_scripts: Mutex<VecDeque<Vec<StreamEvent>>>,
    requests: Mutex<Vec<CompletionRequest>>,
    complete_calls: AtomicUsize,
    stream_calls: AtomicUsize,
}

impl ScriptedModelGateway {
    /// Verilen yanıtları sırayla döndüren gateway kurar (stream scripti
    /// boş; `stream()` hata verir).
    #[must_use]
    pub fn new(responses: Vec<CompletionResponse>) -> Self {
        Self {
            responses: Mutex::new(responses.into()),
            ..Self::default()
        }
    }

    /// Bir stream scripti ekler (builder üslubu): her `stream()` çağrısı
    /// scriptleri sırayla tüketir ve olay dizisini aynen akar.
    #[must_use]
    pub fn with_stream_script(self, events: Vec<StreamEvent>) -> Self {
        lock_guard(&self.stream_scripts).push_back(events);
        self
    }

    /// `complete` çağrı sayısı (fallback zinciri testleri için).
    #[must_use]
    pub fn complete_calls(&self) -> usize {
        self.complete_calls.load(Ordering::SeqCst)
    }

    /// `stream` çağrı sayısı.
    #[must_use]
    pub fn stream_calls(&self) -> usize {
        self.stream_calls.load(Ordering::SeqCst)
    }

    /// Gateway'e ulaşan istekler çağrı sırasıyla (kopya; transcript
    /// doğrulaması için).
    #[must_use]
    pub fn requests(&self) -> Vec<CompletionRequest> {
        lock_guard(&self.requests).clone()
    }

    fn record_request(&self, request: &CompletionRequest) {
        lock_guard(&self.requests).push(request.clone());
    }
}

#[async_trait]
impl ModelGateway for ScriptedModelGateway {
    async fn complete(&self, request: CompletionRequest) -> anyhow::Result<CompletionResponse> {
        self.record_request(&request);
        self.complete_calls.fetch_add(1, Ordering::SeqCst);
        let next = lock_guard(&self.responses).pop_front();
        match next {
            Some(response) => Ok(response),
            None => anyhow::bail!("model scripti tükendi: beklenmeyen complete çağrısı"),
        }
    }

    async fn stream(&self, request: CompletionRequest) -> anyhow::Result<EventStream> {
        self.record_request(&request);
        self.stream_calls.fetch_add(1, Ordering::SeqCst);
        let next = lock_guard(&self.stream_scripts).pop_front();
        let Some(events) = next else {
            anyhow::bail!("stream scripti yok: beklenmeyen stream çağrısı");
        };
        Ok(boxed_event_stream(events))
    }
}

/// Olay dizisini çekirdek [`EventStream`] sözleşmesine kutular.
///
/// `futures_core::Stream`'i elle gerçekleyen minimal adaptör: ek harici
/// crate (futures/tokio-stream) gerektirmeden `Pin<Box<dyn Stream + Send>>`
/// üretir. Öğeler sırayla, tek poll'da birer birer verilir.
fn boxed_event_stream(events: Vec<StreamEvent>) -> EventStream {
    let items: Vec<anyhow::Result<StreamEvent>> = events.into_iter().map(Ok).collect();
    Box::pin(VecEventStream {
        items: items.into_iter(),
    })
}

/// `Vec`'i [`Stream`](futures_core::Stream)'e çeviren tek-atışlı adaptör.
struct VecEventStream {
    items: std::vec::IntoIter<anyhow::Result<StreamEvent>>,
}

impl futures_core::Stream for VecEventStream {
    type Item = anyhow::Result<StreamEvent>;

    fn poll_next(
        mut self: std::pin::Pin<&mut Self>,
        _cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Self::Item>> {
        std::task::Poll::Ready(self.items.next())
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use hermes_core::{Message, StopReason, Usage};

    use super::*;

    fn request(text: &str) -> CompletionRequest {
        CompletionRequest::new("test-model", vec![Message::user(text)])
    }

    fn response(text: &str) -> CompletionResponse {
        CompletionResponse {
            content: text.to_owned(),
            stop_reason: StopReason::Stop,
            usage: Usage {
                input_tokens: 3,
                output_tokens: 2,
                ..Usage::default()
            },
            ..CompletionResponse::default()
        }
    }

    /// Script'li akış senkron hazır geldiğinden noop waker ile tek geçişte
    /// tüketilir (StreamExt dev-bağımlılığı gerektirmemek için).
    fn collect_events(mut stream: EventStream) -> Vec<anyhow::Result<StreamEvent>> {
        let mut context = std::task::Context::from_waker(std::task::Waker::noop());
        let mut collected = Vec::new();
        while let std::task::Poll::Ready(item) = stream.as_mut().poll_next(&mut context) {
            match item {
                Some(event) => collected.push(event),
                None => break,
            }
        }
        collected
    }

    #[tokio::test]
    async fn scripted_responses_pop_in_order_then_fail() {
        let gateway = ScriptedModelGateway::new(vec![response("birinci"), response("ikinci")]);

        let first = gateway.complete(request("selam")).await.unwrap();
        let second = gateway.complete(request("devam")).await.unwrap();
        assert_eq!(first.content, "birinci");
        assert_eq!(second.content, "ikinci");
        assert_eq!(gateway.complete_calls(), 2);

        // Script tükenince sessiz yankı yerine hata: beklenmeyen çağrı
        // test hatası olmalıdır.
        let exhausted = gateway.complete(request("fazla")).await;
        assert!(exhausted.is_err());
        assert_eq!(gateway.complete_calls(), 3);
    }

    #[tokio::test]
    async fn requests_are_recorded_in_call_order() {
        let gateway = ScriptedModelGateway::new(vec![response("birinci"), response("ikinci")]);
        gateway.complete(request("birinci istek")).await.unwrap();
        gateway.complete(request("ikinci istek")).await.unwrap();

        let recorded = gateway.requests();
        assert_eq!(recorded.len(), 2);
        assert_eq!(recorded[0].messages[0].text(), "birinci istek");
        assert_eq!(recorded[1].messages[0].text(), "ikinci istek");
        assert_eq!(recorded[0].model, "test-model");
    }

    #[tokio::test]
    async fn stream_scripts_flow_as_boxed_event_stream() {
        let events = vec![
            StreamEvent::Start {
                model: Some("fake-model".to_owned()),
            },
            StreamEvent::TextDelta {
                delta: "akış".to_owned(),
            },
            StreamEvent::Finish {
                stop_reason: StopReason::Stop,
                usage: Usage::default(),
            },
        ];
        let gateway = ScriptedModelGateway::new(Vec::new()).with_stream_script(events.clone());

        let stream = gateway.stream(request("akışla")).await.unwrap();
        let seen: Vec<StreamEvent> = collect_events(stream)
            .into_iter()
            .map(|item| item.unwrap())
            .collect();
        assert_eq!(seen, events);
        assert_eq!(gateway.stream_calls(), 1);

        // İkinci stream çağrısı script bittiği için hata verir.
        assert!(gateway.stream(request("tekrar")).await.is_err());
    }

    #[tokio::test]
    async fn stream_without_script_fails_immediately() {
        let gateway = ScriptedModelGateway::new(vec![response("boş stream")]);
        let outcome = gateway.stream(request("selam")).await;
        assert!(outcome.is_err());
        assert_eq!(gateway.stream_calls(), 1);
    }
}
