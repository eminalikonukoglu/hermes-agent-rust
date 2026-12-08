//! Router, handler'lar ve SSE köprüsü.
//!
//! Endpoint'ler (OpenAI-uyumlu):
//!
//! | Yol | Metod | Davranış |
//! | --- | --- | --- |
//! | `/v1/chat/completions` | POST | Non-stream: tek `chat.completion` JSON; `stream:true`: `text/event-stream` (SSE, terminal `data: [DONE]`) |
//! | `/v1/responses` | POST | Non-stream: tek `response` objesi; `stream:true`: Responses SSE (`response.created` → deltalari → `response.completed`; `[DONE]` yoktur) |
//! | `/v1/models` | GET | `{ "data": [{ "id": …, "object": "model" }] }` |
//! | `/healthz` | GET | `{ "ok": true }` (auth'suz liveness) |
//!
//! SSE üretimi: çekirdek [`EventStream`] (`hermes-core` sözleşmesi) bir pump
//! görevinde [`StreamEvent`] → OpenAI chunk / Responses event dönüşümünden
//! geçirilir ve `tokio::sync::mpsc` + [`ReceiverStream`] üzerinden
//! `Body::from_stream`'e verilir (`data: {…}\n\n` çerçeveleri). İstemci
//! bağlantıyı kesersek body düşer, pump bir sonraki `send`te çıkar.
//!
//! Yetkilendirme: her endpoint handler'ı [`ApiAuth::authorize`] ile kendi
//! [`ApiScope`] kapsamını ve (RBAC anahtar modunda) anahtar-başına hız
//! sınırını denetler; dev/tekil-token modlarında kapsam denetimi her zaman
//! geçer (PLAN §14).

use std::convert::Infallible;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use axum::body::{Body, Bytes};
use axum::extract::State;
use axum::http::header;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use tokio::sync::mpsc;
use tokio_stream::StreamExt;
use tokio_stream::wrappers::ReceiverStream;
use tracing::warn;
use uuid::Uuid;

use hermes_core::StreamEvent;

use crate::AuthConfig;
use crate::auth::ApiAuth;
use crate::backend::ApiBackend;
use crate::error::ApiError;
use crate::mapping::{
    SseChunker, chat_completion_response, sse_chunk_frame, sse_done_frame, to_core_request,
};
use crate::rbac::ApiScope;
use crate::responses::{
    ResponsesEventWriter, ResponsesRequest, ResponsesResponseBody, ResponsesStreamAssembler,
    echoed_tool_choice, to_core_responses_request,
};
use crate::wire::{ChatCompletionRequest, ModelEntry, ModelListResponse};

/// Paylaşılan uygulama durumu: backend + auth.
#[derive(Clone)]
pub struct AppState {
    /// İstekleri gerçekleştiren backend.
    pub backend: Arc<dyn ApiBackend>,
    /// Bearer token yapılandırması.
    pub auth: AuthConfig,
}

impl std::fmt::Debug for AppState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AppState")
            .field("backend", &"<dyn ApiBackend>")
            .field("auth.token", &self.auth.token.is_some())
            .finish()
    }
}

/// Tam router'ı kurar: `/v1/chat/completions`, `/v1/responses`, `/v1/models`,
/// `/healthz` + OpenAI-uyumlu 404/405 fallback'leri. Dönen `Router` zaten
/// `#[must_use]` olduğundan bu fonksiyona ek işaret gerekmez; `Service` olarak
/// test edilebilir (tower `oneshot`) veya `axum::serve` ile dinlenebilir.
pub fn build_router(state: AppState) -> Router {
    Router::new()
        .route("/v1/chat/completions", post(chat_completions))
        .route("/v1/responses", post(responses_completions))
        .route("/v1/models", get(list_models))
        .route("/healthz", get(healthz))
        .fallback(api_fallback)
        .method_not_allowed_fallback(api_method_fallback)
        .with_state(Arc::new(state))
}

/// Sunucuyu verilen listener üzerinde çalıştırır (CLI/binary katmanı için).
///
/// # Hatalar
/// `axum::serve` hata verirse.
pub async fn serve(listener: tokio::net::TcpListener, state: AppState) -> std::io::Result<()> {
    axum::serve(listener, build_router(state)).await
}

/// Eşleşmeyen tüm yollar → OpenAI-uyumlu 404.
async fn api_fallback() -> ApiError {
    ApiError::route_not_found()
}

/// Eşleşen yol + yanlış metod → OpenAI-uyumlu 405.
async fn api_method_fallback() -> ApiError {
    ApiError::method_not_allowed()
}

/// `GET /healthz` — süreç canlılığı (auth'suz).
async fn healthz() -> Json<serde_json::Value> {
    Json(serde_json::json!({ "ok": true }))
}

/// `GET /v1/models` — backend kataloğunu OpenAI liste biçiminde döner.
async fn list_models(
    State(state): State<Arc<AppState>>,
    auth: ApiAuth,
) -> Result<Json<ModelListResponse>, ApiError> {
    auth.authorize(&state.auth, ApiScope::Models)?;
    let models = state
        .backend
        .models()
        .await
        .map_err(|err| ApiError::internal(format!("model kataloğu alınamadı: {err:#}")))?;
    Ok(Json(ModelListResponse {
        data: models
            .into_iter()
            .map(|id| ModelEntry {
                id,
                object: "model",
            })
            .collect(),
    }))
}

/// `POST /v1/chat/completions` — non-stream JSON veya SSE akışı.
async fn chat_completions(
    State(state): State<Arc<AppState>>,
    auth: ApiAuth,
    body: Bytes,
) -> Result<Response, ApiError> {
    auth.authorize(&state.auth, ApiScope::ChatCompletions)?;
    let request: ChatCompletionRequest = serde_json::from_slice(&body)
        .map_err(|err| ApiError::bad_request(format!("istek gövdesi çözümlenemedi: {err}")))?;
    let core_request = to_core_request(&request)?;

    // Model kataloğu doluysa bilinmeyen model 404 (OpenAI `model_not_found`);
    // katalog boşsa model adı backend'e saygıyla iletilir (proxy senaryosu).
    let models = state
        .backend
        .models()
        .await
        .map_err(|err| ApiError::internal(format!("model kataloğu alınamadı: {err:#}")))?;
    if !models.is_empty() && !models.iter().any(|model| model == &core_request.model) {
        return Err(ApiError::model_not_found(&core_request.model));
    }

    if request.stream {
        stream_completion(state, request, core_request).await
    } else {
        complete_once(state, request, core_request).await
    }
}

/// `POST /v1/responses` — OpenAI Responses API (v0 alt küme): non-stream
/// `response` objesi veya Responses-SSE akışı.
async fn responses_completions(
    State(state): State<Arc<AppState>>,
    auth: ApiAuth,
    body: Bytes,
) -> Result<Response, ApiError> {
    auth.authorize(&state.auth, ApiScope::Responses)?;
    let request: ResponsesRequest = serde_json::from_slice(&body)
        .map_err(|err| ApiError::bad_request(format!("istek gövdesi çözümlenemedi: {err}")))?;
    let core_request = to_core_responses_request(&request)?;
    let tool_choice = echoed_tool_choice(request.tool_choice.as_ref());
    let request_model = core_request.model.clone();

    // Chat ile aynı model-katalog politikası (bkz. [`chat_completions`]).
    let models = state
        .backend
        .models()
        .await
        .map_err(|err| ApiError::internal(format!("model kataloğu alınamadı: {err:#}")))?;
    if !models.is_empty() && !models.iter().any(|model| model == &request_model) {
        return Err(ApiError::model_not_found(&request_model));
    }

    if request.stream {
        stream_response(state, core_request, request_model, tool_choice).await
    } else {
        respond_response_once(state, core_request, request_model, tool_choice).await
    }
}

/// `/v1/responses` non-stream yolu: tek `response` objesi (status
/// `completed`, usage dolu).
async fn respond_response_once(
    state: Arc<AppState>,
    core_request: hermes_core::CompletionRequest,
    request_model: String,
    tool_choice: serde_json::Value,
) -> Result<Response, ApiError> {
    let response = state.backend.complete(core_request).await.map_err(|err| {
        warn!(error = %err, "backend complete hatası");
        ApiError::internal(format!("tamamlama başarısız: {err:#}"))
    })?;
    let id = format!("resp_{}", Uuid::new_v4());
    Ok(Json(ResponsesResponseBody::from_completion(
        &id,
        unix_now(),
        &request_model,
        &response,
        tool_choice,
    ))
    .into_response())
}

/// `/v1/responses` stream yolu: çekirdek [`EventStream`] → Responses SSE
/// gövdesi köprüsü.
async fn stream_response(
    state: Arc<AppState>,
    core_request: hermes_core::CompletionRequest,
    request_model: String,
    tool_choice: serde_json::Value,
) -> Result<Response, ApiError> {
    let events = state.backend.stream(core_request).await.map_err(|err| {
        warn!(error = %err, "backend stream hatası");
        ApiError::internal(format!("akış başlatılamadı: {err:#}"))
    })?;
    let id = format!("resp_{}", Uuid::new_v4());
    let created = unix_now();

    let (sender, receiver) = mpsc::channel::<Result<Bytes, Infallible>>(64);
    tokio::spawn(responses_sse_pump(
        events,
        sender,
        id,
        created,
        request_model,
        tool_choice,
    ));

    let body = Body::from_stream(ReceiverStream::new(receiver));
    Ok((
        [
            (header::CONTENT_TYPE, "text/event-stream"),
            (header::CACHE_CONTROL, "no-cache"),
        ],
        body,
    )
        .into_response())
}

/// Responses SSE pump görevi.
///
/// Event → çerçeve eşlemesi:
///
/// - Akış açılışında `response.created` (in_progress, boş output).
/// - `Start` çerçeve üretmez; sunucu model id'si nihai objeye taşınır.
/// - `TextDelta` → `response.output_text.delta`; `ReasoningDelta` →
///   `response.reasoning_summary_text.delta`.
/// - `ToolCallDelta` → ilk parçada `response.output_item.added`, her argüman
///   parçasında `response.function_call_arguments.delta`.
/// - `Finish` → birikim + usage ile `response.completed` ve pump biter;
///   terminal `data: [DONE]` üretilmez (Responses sözleşmesi).
/// - Event hatası → `response.failed` ve pump biter.
/// - `Finish` olmadan kapanan akış → `response.failed` (erken kapanış).
async fn responses_sse_pump(
    mut events: hermes_core::EventStream,
    sender: mpsc::Sender<Result<Bytes, Infallible>>,
    id: String,
    created: u64,
    model_hint: String,
    tool_choice: serde_json::Value,
) {
    let mut writer = ResponsesEventWriter::new();
    let mut assembler = ResponsesStreamAssembler::new();
    let base = ResponsesResponseBody::in_progress(&id, created, &model_hint, tool_choice);

    let opening = writer.created(&base);
    if sender.send(Ok(Bytes::from(opening))).await.is_err() {
        return; // istemci koptu
    }

    let mut served_model: Option<String> = None;
    while let Some(item) = events.next().await {
        let frame = match item {
            Ok(StreamEvent::Start { model }) => {
                served_model = model.or(served_model);
                continue;
            }
            Ok(StreamEvent::TextDelta { delta }) => {
                assembler.push_text(&delta);
                writer.text_delta(&delta)
            }
            Ok(StreamEvent::ReasoningDelta { delta }) => writer.reasoning_delta(&delta),
            Ok(StreamEvent::ToolCallDelta {
                index,
                id: call_id,
                name,
                arguments_fragment,
            }) => {
                let needs_added = assembler.push_tool_fragment(
                    index,
                    call_id.as_deref(),
                    name.as_deref(),
                    arguments_fragment.as_deref(),
                );
                if needs_added {
                    if let Some(call) = assembler.call(index).cloned() {
                        let added = writer.function_call_added(&call);
                        if sender.send(Ok(Bytes::from(added))).await.is_err() {
                            return; // istemci koptu
                        }
                        assembler.mark_announced(index);
                    }
                }
                let Some(fragment) = arguments_fragment.as_deref() else {
                    continue;
                };
                match assembler.call(index).cloned() {
                    Some(call) => writer.function_arguments_delta(&call, fragment),
                    None => continue,
                }
            }
            Ok(StreamEvent::Finish { usage, .. }) => {
                let (text, calls) = assembler.finished();
                let model = served_model.unwrap_or_else(|| model_hint.clone());
                let completed = ResponsesResponseBody::completed_from_stream(
                    &id,
                    created,
                    &model,
                    text,
                    &calls,
                    usage,
                    base.tool_choice.clone(),
                );
                let closing = writer.completed(&completed);
                let _ = sender.send(Ok(Bytes::from(closing))).await;
                return; // terminal damga: [DONE] yoktur
            }
            Err(err) => {
                warn!(error = %err, "backend akışı hatayla sonlandı");
                let failed = base
                    .clone()
                    .failed_from("api_error", format!("akış hatası: {err:#}"));
                let closing = writer.failed(&failed);
                let _ = sender.send(Ok(Bytes::from(closing))).await;
                return;
            }
        };
        if sender.send(Ok(Bytes::from(frame))).await.is_err() {
            return; // istemci koptu
        }
    }
    // Terminal olayı almadan kapandı: `response.failed` ile kapat.
    let closing = writer.premature_close(&base);
    let _ = sender.send(Ok(Bytes::from(closing))).await;
}

/// Non-stream yolu: tek JSON yanıtı.
async fn complete_once(
    state: Arc<AppState>,
    request: ChatCompletionRequest,
    core_request: hermes_core::CompletionRequest,
) -> Result<Response, ApiError> {
    let response = state.backend.complete(core_request).await.map_err(|err| {
        warn!(error = %err, "backend complete hatası");
        ApiError::internal(format!("tamamlama başarısız: {err:#}"))
    })?;
    let id = format!("chatcmpl-{}", Uuid::new_v4());
    Ok(Json(chat_completion_response(
        response,
        &request.model,
        id,
        unix_now(),
    ))
    .into_response())
}

/// Stream yolu: çekirdek [`EventStream`] → SSE gövdesi köprüsü.
async fn stream_completion(
    state: Arc<AppState>,
    request: ChatCompletionRequest,
    core_request: hermes_core::CompletionRequest,
) -> Result<Response, ApiError> {
    let events = state.backend.stream(core_request).await.map_err(|err| {
        warn!(error = %err, "backend stream hatası");
        ApiError::internal(format!("akış başlatılamadı: {err:#}"))
    })?;
    let id = format!("chatcmpl-{}", Uuid::new_v4());
    let created = unix_now();

    // SSE çerçeveleri kanaldan akar; istemci koparsa body düşer ve pump
    // bir sonraki send'te kapanışı görüp çıkar (backpressure + iptal).
    let (sender, receiver) = mpsc::channel::<Result<Bytes, Infallible>>(64);
    let model_hint = request.model.clone();
    tokio::spawn(sse_pump(events, sender, id, model_hint, created));

    let body = Body::from_stream(ReceiverStream::new(receiver));
    Ok((
        [
            (header::CONTENT_TYPE, "text/event-stream"),
            (header::CACHE_CONTROL, "no-cache"),
        ],
        body,
    )
        .into_response())
}

/// [`EventStream`] tüketip kanala SSE çerçeveleri yazan pump görevi.
///
/// - Normal sonlanış: chunk'lar + terminal `data: [DONE]\n\n`.
/// - Event akışındaki hata: tek `data: {"error": …}` çerçevesi; `[DONE]`
///   gönderilmez (OpenAI akış-içi hata davranışı).
async fn sse_pump(
    mut events: hermes_core::EventStream,
    sender: mpsc::Sender<Result<Bytes, Infallible>>,
    id: String,
    model_hint: String,
    created: u64,
) {
    let mut chunker = SseChunker::new(id, model_hint, created);
    while let Some(item) = events.next().await {
        match item {
            Ok(event) => {
                if let Some(chunk) = chunker.chunk_for(&event) {
                    match sse_chunk_frame(&chunk) {
                        Some(frame) => {
                            if sender.send(Ok(Bytes::from(frame))).await.is_err() {
                                return; // istemci koptu
                            }
                        }
                        None => warn!("SSE chunk serileştirilemedi; çerçeve atlandı"),
                    }
                }
            }
            Err(err) => {
                warn!(error = %err, "backend akışı hatayla sonlandı");
                let frame = ApiError::internal(format!("akış hatası: {err:#}")).to_sse_frame();
                let _ = sender.send(Ok(Bytes::from(frame))).await;
                return;
            }
        }
    }
    // Akış kapanışı: terminal çerçeve.
    let _ = sender.send(Ok(Bytes::from(sse_done_frame()))).await;
}

/// Saniye hassasiyetli Unix zaman damgası; saat geriye giderse 0'a düşer.
fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    #[test]
    fn unix_now_is_monotonic_plausible() {
        let now = unix_now();
        // 2026 civarı: 1_700_000_000 (Kas 2023) üstü makul bir alt sınırdır.
        assert!(now > 1_700_000_000);
    }

    #[test]
    fn app_state_debug_masks_token_presence() {
        let state = AppState {
            backend: Arc::new(Dummy),
            auth: AuthConfig::secured("secret-token"),
        };
        let debug = format!("{state:?}");
        assert!(!debug.contains("secret-token"));
        assert!(debug.contains("true"));
    }

    struct Dummy;

    #[async_trait::async_trait]
    impl ApiBackend for Dummy {
        async fn complete(
            &self,
            _request: hermes_core::CompletionRequest,
        ) -> anyhow::Result<hermes_core::CompletionResponse> {
            anyhow::bail!("unused")
        }

        async fn stream(
            &self,
            _request: hermes_core::CompletionRequest,
        ) -> anyhow::Result<hermes_core::EventStream> {
            anyhow::bail!("unused")
        }

        async fn models(&self) -> anyhow::Result<Vec<String>> {
            Ok(Vec::new())
        }
    }
}
