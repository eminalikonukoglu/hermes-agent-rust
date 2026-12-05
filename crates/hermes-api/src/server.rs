//! Router, handler'lar ve SSE köprüsü.
//!
//! Endpoint'ler (OpenAI-uyumlu):
//!
//! | Yol | Metod | Davranış |
//! | --- | --- | --- |
//! | `/v1/chat/completions` | POST | Non-stream: tek `chat.completion` JSON; `stream:true`: `text/event-stream` (SSE) |
//! | `/v1/models` | GET | `{ "data": [{ "id": …, "object": "model" }] }` |
//! | `/healthz` | GET | `{ "ok": true }` (auth'suz liveness) |
//!
//! SSE üretimi: çekirdek [`EventStream`] (`hermes-core` sözleşmesi) bir pump
//! görevinde [`StreamEvent`] → OpenAI chunk dönüşümünden geçirilir ve
//! `tokio::sync::mpsc` + [`ReceiverStream`] üzerinden `Body::from_stream`'e
//! verilir (`data: {…}\n\n` çerçeveleri, terminal `data: [DONE]\n\n`).
//! İstemci bağlantıyı kesersek body düşer, pump bir sonraki `send`te çıkar.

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

use crate::AuthConfig;
use crate::auth::ApiAuth;
use crate::backend::ApiBackend;
use crate::error::ApiError;
use crate::mapping::{
    SseChunker, chat_completion_response, sse_chunk_frame, sse_done_frame, to_core_request,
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

/// Tam router'ı kurar: `/v1/chat/completions`, `/v1/models`, `/healthz` +
/// OpenAI-uyumlu 404/405 fallback'leri. Dönen `Router` zaten `#[must_use]`
/// olduğundan bu fonksiyona ek işaret gerekmez; `Service` olarak test
/// edilebilir (tower `oneshot`) veya `axum::serve` ile dinlenebilir.
pub fn build_router(state: AppState) -> Router {
    Router::new()
        .route("/v1/chat/completions", post(chat_completions))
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
    _auth: ApiAuth,
) -> Result<Json<ModelListResponse>, ApiError> {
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
    _auth: ApiAuth,
    body: Bytes,
) -> Result<Response, ApiError> {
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
