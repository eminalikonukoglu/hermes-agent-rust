//! Router entegrasyon testleri — tamamen offline.
//!
//! Socket kurulmaz: Router, `tower::ServiceExt::oneshot` ile doğrudan sevk
//! edilir; backend, [`ApiBackend`]'i script'leyen sahtedir. Amaç OpenAI
//! şema uyumluluğunu (non-stream JSON, SSE çerçeveleri, hata gövdeleri),
//! auth davranışını ve model kataloğu 404'ünü doğrulamaktır.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use axum::Router;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use hermes_api::{ApiBackend, ApiKey, AuthConfig, RateLimit};
use hermes_core::{
    CompletionRequest, CompletionResponse, EventStream, StopReason, StreamEvent, ToolCall, Usage,
};
use tower::ServiceExt;

/// Script'li sahte backend: complete sabit yanıt (veya hatâ), stream script
/// akışı (isteğe bağlı kurulum/orta-akış hatası), models sabit liste.
struct MockBackend {
    complete_response: CompletionResponse,
    complete_error: Option<String>,
    stream_events: Vec<StreamEvent>,
    stream_setup_error: Option<String>,
    midstream_error_index: Option<usize>,
    models: Vec<String>,
}

impl MockBackend {
    /// Metin yanıtı + düz metin akışı veren standart mock.
    fn text(models: Vec<String>) -> Self {
        Self {
            complete_response: CompletionResponse {
                content: "Merhaba dünya".to_string(),
                usage: Usage {
                    input_tokens: 7,
                    output_tokens: 3,
                    ..Usage::default()
                },
                ..CompletionResponse::default()
            },
            complete_error: None,
            stream_events: vec![
                StreamEvent::Start {
                    model: Some("server-model".to_string()),
                },
                StreamEvent::TextDelta {
                    delta: "Mer".to_string(),
                },
                StreamEvent::TextDelta {
                    delta: "ha".to_string(),
                },
                StreamEvent::TextDelta {
                    delta: "ba dünya".to_string(),
                },
                StreamEvent::Finish {
                    stop_reason: StopReason::Stop,
                    usage: Usage {
                        input_tokens: 7,
                        output_tokens: 3,
                        ..Usage::default()
                    },
                },
            ],
            stream_setup_error: None,
            midstream_error_index: None,
            models,
        }
    }

    /// Tool çağrısı döndüren non-stream mock.
    fn tool_calls(models: Vec<String>) -> Self {
        let mock = Self {
            complete_response: CompletionResponse::from_tool_calls(vec![ToolCall::new(
                "call-42",
                "read_file",
                r#"{"path":"a.txt"}"#,
            )]),
            complete_error: None,
            stream_events: vec![
                StreamEvent::Start { model: None },
                StreamEvent::ToolCallDelta {
                    index: 0,
                    id: Some("call-42".to_string()),
                    name: Some("read_file".to_string()),
                    arguments_fragment: Some(r#"{"path":"#.to_string()),
                },
                StreamEvent::ToolCallDelta {
                    index: 0,
                    id: None,
                    name: None,
                    arguments_fragment: Some(r#""a.txt"}"#.to_string()),
                },
                StreamEvent::Finish {
                    stop_reason: StopReason::ToolCalls,
                    usage: Usage {
                        input_tokens: 20,
                        output_tokens: 6,
                        ..Usage::default()
                    },
                },
            ],
            stream_setup_error: None,
            midstream_error_index: None,
            models,
        };
        // Bu mock'un complete yanıtı zaten tool-call'dur; stream scripti de
        // tool çağrısı parçaları taşır.
        mock
    }

    /// complete her zaman hata veren mock (500 yolu).
    fn failing_complete(models: Vec<String>) -> Self {
        let mut mock = Self::text(models);
        mock.complete_error = Some("upstream patladı".to_string());
        mock
    }

    /// stream kurulumu hata veren mock (SSE başlatılamaz → 500).
    fn failing_stream_setup(models: Vec<String>) -> Self {
        let mut mock = Self::text(models);
        mock.stream_setup_error = Some("akış açılamadı".to_string());
        mock
    }

    /// Verilen script indeksinden ÖNCE ortadan hata fırlatan akış scripti
    /// (SSE-içi hata çerçevesi yolu).
    fn with_midstream_error(mut self, before_index: usize) -> Self {
        self.midstream_error_index = Some(before_index);
        self
    }

    /// Terminal `Finish` olayını atan akış scripti (Responses pump'ının
    /// "erken kapanış → response.failed" yolu).
    fn without_finish(mut self) -> Self {
        self.stream_events.pop();
        self
    }
}

/// Çekirdek isteği yakalayan sarmalayıcı: Responses → çekirdek çevirisinin
/// HTTP katmanından doğrulanması için.
struct CaptureBackend {
    captured: Mutex<Option<CompletionRequest>>,
    inner: MockBackend,
}

impl CaptureBackend {
    fn text(models: Vec<String>) -> Self {
        Self {
            captured: Mutex::new(None),
            inner: MockBackend::text(models),
        }
    }

    fn request(&self) -> CompletionRequest {
        self.captured
            .lock()
            .unwrap()
            .clone()
            .expect("istek yakalanmalıydı")
    }
}

#[async_trait]
impl ApiBackend for CaptureBackend {
    async fn complete(&self, request: CompletionRequest) -> anyhow::Result<CompletionResponse> {
        *self.captured.lock().unwrap() = Some(request);
        self.inner.complete(CompletionRequest::default()).await
    }

    async fn stream(&self, request: CompletionRequest) -> anyhow::Result<EventStream> {
        *self.captured.lock().unwrap() = Some(request);
        self.inner.stream(CompletionRequest::default()).await
    }

    async fn models(&self) -> anyhow::Result<Vec<String>> {
        self.inner.models().await
    }
}

#[async_trait]
impl ApiBackend for MockBackend {
    async fn complete(&self, _request: CompletionRequest) -> anyhow::Result<CompletionResponse> {
        match &self.complete_error {
            Some(message) => Err(anyhow::anyhow!("{message}")),
            None => Ok(self.complete_response.clone()),
        }
    }

    async fn stream(&self, _request: CompletionRequest) -> anyhow::Result<EventStream> {
        if let Some(message) = &self.stream_setup_error {
            anyhow::bail!("{message}");
        }
        let mut items: Vec<anyhow::Result<StreamEvent>> = Vec::new();
        for (index, event) in self.stream_events.iter().enumerate() {
            if self.midstream_error_index == Some(index) {
                items.push(Err(anyhow::anyhow!("orta akış kopması")));
            }
            items.push(Ok(event.clone()));
        }
        Ok(Box::pin(tokio_stream::iter(items)))
    }

    async fn models(&self) -> anyhow::Result<Vec<String>> {
        Ok(self.models.clone())
    }
}

/// Dev modu router'ı (auth yok) + metin mock'u.
fn open_app_with(models: Vec<String>) -> Router {
    hermes_api::build_router(hermes_api::AppState {
        backend: Arc::new(MockBackend::text(models)),
        auth: AuthConfig::open(),
    })
}

/// Secured mod router'ı (Bearer zorunlu).
fn secured_app_with(token: &str, models: Vec<String>) -> Router {
    hermes_api::build_router(hermes_api::AppState {
        backend: Arc::new(MockBackend::text(models)),
        auth: AuthConfig::secured(token),
    })
}

/// POST JSON isteği kurar.
fn post_json(uri: &str, body: &str, auth: Option<&str>) -> Request<Body> {
    let mut builder = Request::builder()
        .method(Method::POST)
        .uri(uri)
        .header(header::CONTENT_TYPE, "application/json");
    if let Some(token) = auth {
        builder = builder.header(header::AUTHORIZATION, format!("Bearer {token}"));
    }
    builder.body(Body::from(body.to_string())).unwrap()
}

/// GET isteği kurar.
fn get_json(uri: &str, auth: Option<&str>) -> Request<Body> {
    let mut builder = Request::builder().method(Method::GET).uri(uri);
    if let Some(token) = auth {
        builder = builder.header(header::AUTHORIZATION, format!("Bearer {token}"));
    }
    builder.body(Body::empty()).unwrap()
}

/// Serbest metodlu istek (405 testleri için).
fn request(method: Method, uri: &str) -> Request<Body> {
    Request::builder()
        .method(method)
        .uri(uri)
        .body(Body::empty())
        .unwrap()
}

/// Yanıt gövdesini UTF-8 metin olarak toplar.
async fn body_text(response: axum::response::Response) -> String {
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    String::from_utf8(bytes.to_vec()).unwrap()
}

/// Yanıt gövdesini JSON değeri olarak toplar.
async fn body_json(response: axum::response::Response) -> serde_json::Value {
    serde_json::from_str(&body_text(response).await).unwrap()
}

/// Standart tek-mesajlı istek gövdesi.
fn chat_body(model: &str, stream: bool) -> String {
    format!(
        r#"{{"model": "{model}", "messages": [{{"role": "user", "content": "selam"}}], "stream": {stream}}}"#
    )
}

/// SSE gövdesini `data:` yüklerine ayırır (terminal [DONE] dahil).
fn parse_sse(raw: &str) -> Vec<&str> {
    raw.split("\n\n")
        .filter(|frame| !frame.is_empty())
        .map(|frame| {
            assert!(
                frame.starts_with("data: "),
                "her SSE çerçevesi `data: ` ile başlamalı: {frame:?}"
            );
            &frame["data: ".len()..]
        })
        .collect()
}

/// `[DONE]` hariç tüm `data:` yüklerini JSON chunk olarak çözümler.
fn parse_chunks(frames: &[&str]) -> Vec<serde_json::Value> {
    frames[..frames.len() - 1]
        .iter()
        .map(|payload| serde_json::from_str(payload).unwrap())
        .collect()
}

// ---------------------------------------------------------------------------
// healthz + models
// ---------------------------------------------------------------------------

#[tokio::test]
async fn healthz_returns_ok_true() {
    let response = open_app_with(vec![])
        .oneshot(get_json("/healthz", None))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let value = body_json(response).await;
    assert_eq!(value, serde_json::json!({"ok": true}));
}

#[tokio::test]
async fn models_lists_backend_catalog() {
    let response = open_app_with(vec!["gpt-4o-mini".to_string(), "local-llama".to_string()])
        .oneshot(get_json("/v1/models", None))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let value = body_json(response).await;
    assert_eq!(
        value,
        serde_json::json!({
            "data": [
                {"id": "gpt-4o-mini", "object": "model"},
                {"id": "local-llama", "object": "model"}
            ]
        })
    );
}

// ---------------------------------------------------------------------------
// Non-stream
// ---------------------------------------------------------------------------

#[tokio::test]
async fn non_stream_happy_path_matches_openai_schema() {
    let response = open_app_with(vec!["gpt-4o-mini".to_string()])
        .oneshot(post_json(
            "/v1/chat/completions",
            &chat_body("gpt-4o-mini", false),
            None,
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok()),
        Some("application/json")
    );

    let value = body_json(response).await;
    assert!(value["id"].as_str().unwrap().starts_with("chatcmpl-"));
    assert_eq!(value["object"], "chat.completion");
    assert!(value["created"].as_u64().unwrap() > 1_700_000_000);
    assert_eq!(value["model"], "gpt-4o-mini");
    assert_eq!(value["choices"].as_array().unwrap().len(), 1);
    let choice = &value["choices"][0];
    assert_eq!(choice["index"], 0);
    assert_eq!(choice["finish_reason"], "stop");
    assert_eq!(choice["message"]["role"], "assistant");
    assert_eq!(choice["message"]["content"], "Merhaba dünya");
    assert!(choice["message"].get("tool_calls").is_none());
    assert_eq!(value["usage"]["prompt_tokens"], 7);
    assert_eq!(value["usage"]["completion_tokens"], 3);
    assert_eq!(value["usage"]["total_tokens"], 10);
}

#[tokio::test]
async fn non_stream_tool_calls_map_to_openai_shape() {
    let app = hermes_api::build_router(hermes_api::AppState {
        backend: Arc::new(MockBackend::tool_calls(vec!["m".to_string()])),
        auth: AuthConfig::open(),
    });
    let response = app
        .oneshot(post_json(
            "/v1/chat/completions",
            &chat_body("m", false),
            None,
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let value = body_json(response).await;
    assert_eq!(value["choices"][0]["finish_reason"], "tool_calls");
    assert_eq!(
        value["choices"][0]["message"]["content"],
        serde_json::Value::Null
    );
    let calls = value["choices"][0]["message"]["tool_calls"]
        .as_array()
        .unwrap();
    assert_eq!(calls[0]["id"], "call-42");
    assert_eq!(calls[0]["type"], "function");
    assert_eq!(calls[0]["function"]["name"], "read_file");
    assert_eq!(calls[0]["function"]["arguments"], r#"{"path":"a.txt"}"#);
}

// ---------------------------------------------------------------------------
// Stream (SSE)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn stream_produces_sse_with_done_terminal() {
    let response = open_app_with(vec!["gpt-4o-mini".to_string()])
        .oneshot(post_json(
            "/v1/chat/completions",
            &chat_body("gpt-4o-mini", true),
            None,
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok()),
        Some("text/event-stream")
    );

    let raw = body_text(response).await;
    let frames = parse_sse(&raw);
    assert_eq!(frames.last().copied(), Some("[DONE]"));

    let chunks = parse_chunks(&frames);
    assert!(
        chunks.len() >= 3,
        "beklenti ≥3 chunk, gelen: {}",
        chunks.len()
    );

    let shared_id = chunks[0]["id"].as_str().unwrap().to_string();
    assert!(shared_id.starts_with("chatcmpl-"));
    let last_index = chunks.len() - 1;
    let mut content = String::new();
    for (index, chunk) in chunks.iter().enumerate() {
        assert_eq!(chunk["object"], "chat.completion.chunk");
        assert_eq!(chunk["id"].as_str().unwrap(), shared_id);
        assert_eq!(chunk["choices"][0]["index"], 0);
        if index == 0 {
            assert_eq!(chunk["choices"][0]["delta"]["role"], "assistant");
        } else {
            assert!(chunk["choices"][0]["delta"].get("role").is_none());
            if let Some(text) = chunk["choices"][0]["delta"]["content"].as_str() {
                content.push_str(text);
            }
        }
        if index < last_index {
            assert_eq!(
                chunk["choices"][0]["finish_reason"],
                serde_json::Value::Null
            );
        }
    }
    assert_eq!(content, "Merhaba dünya");

    let last = chunks.last().unwrap();
    assert_eq!(last["choices"][0]["finish_reason"], "stop");
    assert_eq!(last["usage"]["prompt_tokens"], 7);
    assert_eq!(last["usage"]["completion_tokens"], 3);
    assert_eq!(last["usage"]["total_tokens"], 10);
}

#[tokio::test]
async fn stream_tool_call_chunks_carry_index_id_name_arguments() {
    let app = hermes_api::build_router(hermes_api::AppState {
        backend: Arc::new(MockBackend::tool_calls(vec!["m".to_string()])),
        auth: AuthConfig::open(),
    });
    let response = app
        .oneshot(post_json(
            "/v1/chat/completions",
            &chat_body("m", true),
            None,
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let raw = body_text(response).await;
    let frames = parse_sse(&raw);
    assert_eq!(frames.last().copied(), Some("[DONE]"));
    let chunks = parse_chunks(&frames);

    let first_call = &chunks[1]["choices"][0]["delta"]["tool_calls"][0];
    assert_eq!(first_call["index"], 0);
    assert_eq!(first_call["id"], "call-42");
    assert_eq!(first_call["type"], "function");
    assert_eq!(first_call["function"]["name"], "read_file");
    assert_eq!(first_call["function"]["arguments"], r#"{"path":"#);

    let second_call = &chunks[2]["choices"][0]["delta"]["tool_calls"][0];
    assert_eq!(second_call["index"], 0);
    assert!(second_call.get("id").is_none());
    assert!(second_call.get("type").is_none());
    assert!(second_call["function"].get("name").is_none());
    assert_eq!(second_call["function"]["arguments"], r#""a.txt"}"#);

    let last = chunks.last().unwrap();
    assert_eq!(last["choices"][0]["finish_reason"], "tool_calls");
}

#[tokio::test]
async fn stream_midstream_error_yields_error_frame_without_done() {
    let app = hermes_api::build_router(hermes_api::AppState {
        backend: Arc::new(MockBackend::text(vec![]).with_midstream_error(1)),
        auth: AuthConfig::open(),
    });
    let response = app
        .oneshot(post_json(
            "/v1/chat/completions",
            &chat_body("any", true),
            None,
        ))
        .await
        .unwrap();
    // Akış 200 ile açılır; hata gövde içinde taşınır (OpenAI davranışı).
    assert_eq!(response.status(), StatusCode::OK);
    let raw = body_text(response).await;
    let frames = parse_sse(&raw);
    assert!(
        !frames.contains(&"[DONE]"),
        "hata sonrası [DONE] gönderilmez"
    );
    let error_frame = frames
        .iter()
        .map(|payload| serde_json::from_str::<serde_json::Value>(payload).unwrap())
        .find(|value| value.get("error").is_some())
        .expect("hata çerçevesi bekleniyordu");
    assert_eq!(error_frame["error"]["type"], "api_error");
    assert!(
        error_frame["error"]["message"]
            .as_str()
            .unwrap()
            .contains("orta akış kopması")
    );
}

#[tokio::test]
async fn stream_setup_failure_is_500() {
    let app = hermes_api::build_router(hermes_api::AppState {
        backend: Arc::new(MockBackend::failing_stream_setup(vec![])),
        auth: AuthConfig::open(),
    });
    let response = app
        .oneshot(post_json(
            "/v1/chat/completions",
            &chat_body("any", true),
            None,
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
    let value = body_json(response).await;
    assert_eq!(value["error"]["type"], "api_error");
}

// ---------------------------------------------------------------------------
// Hata yolları
// ---------------------------------------------------------------------------

#[tokio::test]
async fn unknown_model_is_404_with_openai_error_schema() {
    let response = open_app_with(vec!["known-model".to_string()])
        .oneshot(post_json(
            "/v1/chat/completions",
            &chat_body("gpt-nonexistent", false),
            None,
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    let value = body_json(response).await;
    assert_eq!(value["error"]["type"], "invalid_request_error");
    assert_eq!(value["error"]["code"], "model_not_found");
    assert!(
        value["error"]["message"]
            .as_str()
            .unwrap()
            .contains("gpt-nonexistent")
    );
}

#[tokio::test]
async fn empty_model_catalog_passes_model_through() {
    // Katalog boş → model adı backend'e saygıyla iletilir (proxy senaryosu).
    let response = open_app_with(vec![])
        .oneshot(post_json(
            "/v1/chat/completions",
            &chat_body("herhangi-bir-model", false),
            None,
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
}

#[tokio::test]
async fn invalid_json_body_is_400() {
    let response = open_app_with(vec![])
        .oneshot(post_json("/v1/chat/completions", "{not-json", None))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let value = body_json(response).await;
    assert_eq!(value["error"]["type"], "invalid_request_error");
}

#[tokio::test]
async fn missing_model_field_is_400() {
    let response = open_app_with(vec![])
        .oneshot(post_json(
            "/v1/chat/completions",
            r#"{"messages": [{"role": "user", "content": "selam"}]}"#,
            None,
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let value = body_json(response).await;
    assert_eq!(value["error"]["type"], "invalid_request_error");
}

#[tokio::test]
async fn empty_messages_is_400() {
    let response = open_app_with(vec![])
        .oneshot(post_json(
            "/v1/chat/completions",
            r#"{"model": "m", "messages": []}"#,
            None,
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let value = body_json(response).await;
    assert!(
        value["error"]["message"]
            .as_str()
            .unwrap()
            .contains("messages")
    );
}

#[tokio::test]
async fn unknown_message_role_is_400() {
    let response = open_app_with(vec![])
        .oneshot(post_json(
            "/v1/chat/completions",
            r#"{"model": "m", "messages": [{"role": "robot", "content": "x"}]}"#,
            None,
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn complete_backend_failure_is_500_with_error_schema() {
    let app = hermes_api::build_router(hermes_api::AppState {
        backend: Arc::new(MockBackend::failing_complete(vec![])),
        auth: AuthConfig::open(),
    });
    let response = app
        .oneshot(post_json(
            "/v1/chat/completions",
            &chat_body("any", false),
            None,
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
    let value = body_json(response).await;
    assert_eq!(value["error"]["type"], "api_error");
    assert!(
        value["error"]["message"]
            .as_str()
            .unwrap()
            .contains("upstream patladı")
    );
}

// ---------------------------------------------------------------------------
// Router yüzeyi: 404 / 405 fallback'leri
// ---------------------------------------------------------------------------

#[tokio::test]
async fn unknown_route_is_404_with_openai_error_schema() {
    let response = open_app_with(vec![])
        .oneshot(get_json("/v1/nope", None))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    let value = body_json(response).await;
    assert_eq!(value["error"]["type"], "invalid_request_error");
}

#[tokio::test]
async fn wrong_method_is_405_with_openai_error_schema() {
    let response = open_app_with(vec![])
        .oneshot(request(Method::PUT, "/v1/models"))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::METHOD_NOT_ALLOWED);
    let value = body_json(response).await;
    assert_eq!(value["error"]["type"], "invalid_request_error");
}

// ---------------------------------------------------------------------------
// Auth
// ---------------------------------------------------------------------------

#[tokio::test]
async fn secured_mode_rejects_missing_token() {
    let app = secured_app_with("sesame", vec![]);
    let response = app
        .oneshot(post_json(
            "/v1/chat/completions",
            &chat_body("any", false),
            None,
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    let value = body_json(response).await;
    assert_eq!(value["error"]["type"], "authentication_error");
}

#[tokio::test]
async fn secured_mode_rejects_wrong_token() {
    let app = secured_app_with("sesame", vec![]);
    let response = app
        .oneshot(post_json(
            "/v1/chat/completions",
            &chat_body("any", false),
            Some("yanlis-token"),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn secured_mode_rejects_non_bearer_scheme() {
    let app = secured_app_with("sesame", vec![]);
    let request = Request::builder()
        .method(Method::GET)
        .uri("/v1/models")
        .header(header::AUTHORIZATION, "Basic c2VzYW1l")
        .body(Body::empty())
        .unwrap();
    let response = app.oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn secured_mode_accepts_correct_token() {
    let app = secured_app_with("sesame", vec![]);
    let response = app
        .oneshot(post_json(
            "/v1/chat/completions",
            &chat_body("any", false),
            Some("sesame"),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
}

#[tokio::test]
async fn secured_mode_guards_models_endpoint_too() {
    let app = secured_app_with("sesame", vec!["m".to_string()]);
    let unauthorized = app
        .clone()
        .oneshot(get_json("/v1/models", None))
        .await
        .unwrap();
    assert_eq!(unauthorized.status(), StatusCode::UNAUTHORIZED);

    let authorized = app
        .oneshot(get_json("/v1/models", Some("sesame")))
        .await
        .unwrap();
    assert_eq!(authorized.status(), StatusCode::OK);
}

#[tokio::test]
async fn dev_mode_serves_without_auth_header() {
    // Auth yapılandırılmamış (dev modu): hiç header olmadan 200.
    let response = open_app_with(vec![])
        .oneshot(post_json(
            "/v1/chat/completions",
            &chat_body("any", false),
            None,
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
}

#[tokio::test]
async fn auth_runs_before_body_validation() {
    // Bozuk gövde + eksik auth: 401 beklenir (auth, gövde çözümünden önce).
    let app = secured_app_with("sesame", vec![]);
    let response = app
        .oneshot(post_json("/v1/chat/completions", "{broken", None))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
}

// ---------------------------------------------------------------------------
// RBAC: API key → scope + anahtar-başına hız sınırı (PLAN §14)
// ---------------------------------------------------------------------------

/// RBAC modu router'ı: anahtar tablosu etkin, token alanı yok sayılır.
fn rbac_app(models: Vec<String>, keys: Vec<ApiKey>) -> Router {
    hermes_api::build_router(hermes_api::AppState {
        backend: Arc::new(MockBackend::text(models)),
        auth: AuthConfig::open().with_keys(keys),
    })
}

/// Kapsamı `chat` olan hız-limitli anahtar.
fn chat_key(limit: Option<RateLimit>) -> ApiKey {
    let key = ApiKey::from_strings("sk-chat", "cli", ["chat"]).unwrap();
    match limit {
        Some(limit) => key.with_rate_limit(limit),
        None => key,
    }
}

#[tokio::test]
async fn rbac_scope_mismatch_is_403_permission_error() {
    let app = rbac_app(vec!["m".to_string()], vec![chat_key(None)]);
    let allowed = app
        .clone()
        .oneshot(post_json(
            "/v1/chat/completions",
            &chat_body("m", false),
            Some("sk-chat"),
        ))
        .await
        .unwrap();
    assert_eq!(allowed.status(), StatusCode::OK);

    // `models` kapsamı yok → 403 + permission_error zarfı.
    let denied = app
        .oneshot(get_json("/v1/models", Some("sk-chat")))
        .await
        .unwrap();
    assert_eq!(denied.status(), StatusCode::FORBIDDEN);
    let value = body_json(denied).await;
    assert_eq!(value["error"]["type"], "permission_error");
    assert_eq!(value["error"]["code"], "insufficient_permissions");
    assert!(
        value["error"]["message"]
            .as_str()
            .unwrap()
            .contains("models")
    );
}

#[tokio::test]
async fn rbac_models_only_key_lists_models_but_not_chat() {
    let app = rbac_app(
        vec!["m".to_string()],
        vec![ApiKey::from_strings("sk-report", "rapor", ["models"]).unwrap()],
    );
    let allowed = app
        .clone()
        .oneshot(get_json("/v1/models", Some("sk-report")))
        .await
        .unwrap();
    assert_eq!(allowed.status(), StatusCode::OK);

    let denied = app
        .oneshot(post_json(
            "/v1/chat/completions",
            &chat_body("m", false),
            Some("sk-report"),
        ))
        .await
        .unwrap();
    assert_eq!(denied.status(), StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn rbac_unknown_key_is_401_and_missing_header_is_401() {
    let app = rbac_app(vec![], vec![chat_key(None)]);
    let missing = app
        .clone()
        .oneshot(post_json(
            "/v1/chat/completions",
            &chat_body("m", false),
            None,
        ))
        .await
        .unwrap();
    assert_eq!(missing.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(
        body_json(missing).await["error"]["type"],
        "authentication_error"
    );

    let wrong = app
        .oneshot(post_json(
            "/v1/chat/completions",
            &chat_body("m", false),
            Some("sk-yabanci"),
        ))
        .await
        .unwrap();
    assert_eq!(wrong.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn rbac_legacy_token_is_shadowed_by_key_table() {
    // RBAC modu etkinken (tablo boş değil) tekil token alanı yok sayılır:
    // yalnız tablodaki anahtarlar geçer.
    let app = hermes_api::build_router(hermes_api::AppState {
        backend: Arc::new(MockBackend::text(vec![])),
        auth: AuthConfig::secured("legacy-token").with_keys(vec![chat_key(None)]),
    });
    let legacy = app
        .clone()
        .oneshot(post_json(
            "/v1/chat/completions",
            &chat_body("m", false),
            Some("legacy-token"),
        ))
        .await
        .unwrap();
    assert_eq!(legacy.status(), StatusCode::UNAUTHORIZED);

    let key = app
        .oneshot(post_json(
            "/v1/chat/completions",
            &chat_body("m", false),
            Some("sk-chat"),
        ))
        .await
        .unwrap();
    assert_eq!(key.status(), StatusCode::OK);
}

#[tokio::test]
async fn rbac_per_key_rate_limit_returns_429_with_retry_after() {
    let limit = RateLimit {
        requests_per_window: 1,
        window_secs: 3600, // test penceresi içinde taşma olmasın
    };
    let app = rbac_app(vec![], vec![chat_key(Some(limit))]);
    let first = app
        .clone()
        .oneshot(post_json(
            "/v1/chat/completions",
            &chat_body("m", false),
            Some("sk-chat"),
        ))
        .await
        .unwrap();
    assert_eq!(first.status(), StatusCode::OK);

    let second = app
        .oneshot(post_json(
            "/v1/chat/completions",
            &chat_body("m", false),
            Some("sk-chat"),
        ))
        .await
        .unwrap();
    assert_eq!(second.status(), StatusCode::TOO_MANY_REQUESTS);
    let retry_after = second
        .headers()
        .get(header::RETRY_AFTER)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse::<u64>().ok());
    assert!(retry_after.is_some_and(|seconds| seconds >= 1));
    let value = body_json(second).await;
    assert_eq!(value["error"]["type"], "rate_limit_error");
    assert_eq!(value["error"]["code"], "rate_limit_exceeded");
}

#[tokio::test]
async fn rbac_key_without_rate_limit_is_not_throttled() {
    let app = rbac_app(vec![], vec![chat_key(None)]);
    for _ in 0..3 {
        let response = app
            .clone()
            .oneshot(post_json(
                "/v1/chat/completions",
                &chat_body("m", false),
                Some("sk-chat"),
            ))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
    }
}

// ---------------------------------------------------------------------------
// /v1/responses — non-stream
// ---------------------------------------------------------------------------

fn responses_body(body: &str) -> Request<Body> {
    post_json("/v1/responses", body, None)
}

#[tokio::test]
async fn responses_non_stream_matches_official_shape() {
    let response = open_app_with(vec!["gpt-4o-mini".to_string()])
        .oneshot(responses_body(
            r#"{"model": "gpt-4o-mini", "input": "selam", "instructions": "kısa cevap ver"}"#,
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok()),
        Some("application/json")
    );

    let value = body_json(response).await;
    assert!(value["id"].as_str().unwrap().starts_with("resp_"));
    assert_eq!(value["object"], "response");
    assert!(value["created_at"].as_u64().unwrap() > 1_700_000_000);
    assert_eq!(value["status"], "completed");
    // Non-stream: complete yanıtı model bildirmezse istenen model yansır.
    assert_eq!(value["model"], "gpt-4o-mini");
    assert_eq!(value["tool_choice"], "auto");
    assert!(value.get("error").is_none());

    let output = value["output"].as_array().unwrap();
    assert_eq!(output.len(), 1);
    assert_eq!(output[0]["type"], "message");
    assert_eq!(output[0]["id"], "msg_0");
    assert_eq!(output[0]["role"], "assistant");
    assert_eq!(output[0]["status"], "completed");
    let content = output[0]["content"].as_array().unwrap();
    assert_eq!(content[0]["type"], "output_text");
    assert_eq!(content[0]["text"], "Merhaba dünya");
    assert_eq!(content[0]["annotations"], serde_json::json!([]));

    assert_eq!(value["usage"]["input_tokens"], 7);
    assert_eq!(value["usage"]["input_tokens_details"]["cached_tokens"], 0);
    assert_eq!(value["usage"]["output_tokens"], 3);
    assert_eq!(
        value["usage"]["output_tokens_details"]["reasoning_tokens"],
        0
    );
    assert_eq!(value["usage"]["total_tokens"], 10);
}

#[tokio::test]
async fn responses_non_stream_tool_call_item_shape() {
    let app = hermes_api::build_router(hermes_api::AppState {
        backend: Arc::new(MockBackend::tool_calls(vec!["m".to_string()])),
        auth: AuthConfig::open(),
    });
    let response = app
        .oneshot(responses_body(r#"{"model": "m", "input": "dosyayı oku"}"#))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let value = body_json(response).await;
    let output = value["output"].as_array().unwrap();
    assert_eq!(output[0]["type"], "function_call");
    assert_eq!(output[0]["id"], "fc_0");
    assert_eq!(output[0]["call_id"], "call-42");
    assert_eq!(output[0]["name"], "read_file");
    assert_eq!(output[0]["arguments"], r#"{"path":"a.txt"}"#);
}

#[tokio::test]
async fn responses_maps_input_instructions_and_tool_choice_none_to_core() {
    let backend = Arc::new(CaptureBackend::text(vec![]));
    let app = hermes_api::build_router(hermes_api::AppState {
        backend: backend.clone() as Arc<dyn ApiBackend>,
        auth: AuthConfig::open(),
    });
    let response = app
        .oneshot(responses_body(
            r#"{
                "model": "m",
                "instructions": "kısa cevap ver",
                "input": [
                    {"type": "message", "role": "user", "content": "dosyayı oku"},
                    {"type": "function_call", "call_id": "call-1", "name": "read_file", "arguments": "{\"p\":1}"},
                    {"type": "function_call_output", "call_id": "call-1", "output": "sonuç"}
                ],
                "tools": [{"type": "function", "name": "read_file", "parameters": {}}],
                "tool_choice": "none",
                "max_output_tokens": 64,
                "temperature": 0.2,
                "previous_response_id": "resp_eski"
            }"#,
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);

    let captured = backend.request();
    assert_eq!(captured.messages.len(), 4);
    assert_eq!(captured.messages[0].role, hermes_core::Role::System);
    assert_eq!(captured.messages[0].text(), "kısa cevap ver");
    assert_eq!(captured.messages[1].text(), "dosyayı oku");
    let calls = captured.messages[2].tool_calls().unwrap();
    assert_eq!(calls[0].id, "call-1");
    assert_eq!(captured.messages[3].tool_call_id.as_deref(), Some("call-1"));
    // tool_choice none: çekirdek isteğe tool GEÇMEZ.
    assert!(captured.tools.is_empty());
    assert_eq!(captured.max_output_tokens, Some(64));
    assert_eq!(captured.temperature, Some(0.2));
}

#[tokio::test]
async fn responses_tool_choice_validation_errors() {
    let app = open_app_with(vec![]);

    // required ama tools boş → 400.
    let response = app
        .clone()
        .oneshot(responses_body(
            r#"{"model": "m", "input": "selam", "tool_choice": "required"}"#,
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);

    // specific ama ad listede yok → 400.
    let response = app
        .clone()
        .oneshot(responses_body(
            r#"{"model": "m", "input": "selam",
                "tools": [{"type": "function", "name": "read_file", "parameters": {}}],
                "tool_choice": {"type": "function", "name": "write_file"}}"#,
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);

    // bilinmeyen tool_choice yazısı → 400 (serde).
    let response = app
        .clone()
        .oneshot(responses_body(
            r#"{"model": "m", "input": "selam", "tool_choice": "belirsiz"}"#,
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);

    // bilinmeyen input item tipi → 400 (sessizce düşürülmez).
    let response = app
        .oneshot(responses_body(
            r#"{"model": "m", "input": [{"type": "web_search_call", "query": "hermes"}]}"#,
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
}

// ---------------------------------------------------------------------------
// /v1/responses — SSE çerçeve altınları
// ---------------------------------------------------------------------------

/// Tüm `data:` yüklerini JSON event olarak çözümler (Responses'ta [DONE]
/// üretilmez; her çerçeve JSON'dur).
fn parse_response_events(raw: &str) -> Vec<serde_json::Value> {
    parse_sse(raw)
        .iter()
        .map(|payload| {
            assert!(
                !payload.contains('\n'),
                "event yükü tek satır olmalı: {payload:?}"
            );
            serde_json::from_str(payload).unwrap()
        })
        .collect()
}

#[tokio::test]
async fn responses_stream_golden_event_sequence() {
    let response = open_app_with(vec!["gpt-4o-mini".to_string()])
        .oneshot(responses_body(
            r#"{"model": "gpt-4o-mini", "input": "selam", "stream": true}"#,
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok()),
        Some("text/event-stream")
    );

    let raw = body_text(response).await;
    let events = parse_response_events(&raw);
    let types: Vec<&str> = events
        .iter()
        .map(|event| event["type"].as_str().unwrap())
        .collect();
    assert_eq!(
        types,
        vec![
            "response.created",
            "response.output_text.delta",
            "response.output_text.delta",
            "response.output_text.delta",
            "response.completed",
        ]
    );

    // Sıra numaraları 0'dan itibaren sıkı artar.
    for (index, event) in events.iter().enumerate() {
        assert_eq!(event["sequence_number"], serde_json::json!(index as u64));
    }

    let created = &events[0]["response"];
    assert_eq!(created["status"], "in_progress");
    assert_eq!(created["model"], "gpt-4o-mini");
    assert_eq!(created["output"], serde_json::json!([]));
    assert!(created.get("usage").is_none());

    let mut text = String::new();
    for event in &events[1..4] {
        assert_eq!(event["item_id"], "msg_0");
        assert_eq!(event["output_index"], 0);
        assert_eq!(event["content_index"], 0);
        text.push_str(event["delta"].as_str().unwrap());
    }
    assert_eq!(text, "Merhaba dünya");

    let completed = &events[4]["response"];
    assert_eq!(completed["status"], "completed");
    assert_eq!(completed["model"], "server-model"); // Start bildirimi kazandı
    assert_eq!(
        completed["output"][0]["content"][0]["text"],
        "Merhaba dünya"
    );
    assert_eq!(completed["usage"]["total_tokens"], 10);
    assert!(completed.get("error").is_none());
}

#[tokio::test]
async fn responses_stream_tool_call_framing() {
    let app = hermes_api::build_router(hermes_api::AppState {
        backend: Arc::new(MockBackend::tool_calls(vec!["m".to_string()])),
        auth: AuthConfig::open(),
    });
    let response = app
        .oneshot(responses_body(
            r#"{"model": "m", "input": "dosyayı oku", "stream": true}"#,
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);

    let raw = body_text(response).await;
    let events = parse_response_events(&raw);
    let types: Vec<&str> = events
        .iter()
        .map(|event| event["type"].as_str().unwrap())
        .collect();
    assert_eq!(
        types,
        vec![
            "response.created",
            "response.output_item.added",
            "response.function_call_arguments.delta",
            "response.function_call_arguments.delta",
            "response.completed",
        ]
    );

    let added = &events[1]["item"];
    assert_eq!(added["type"], "function_call");
    assert_eq!(added["id"], "fc_0");
    assert_eq!(added["call_id"], "call-42");
    assert_eq!(added["name"], "read_file");
    assert_eq!(added["arguments"], "");
    assert_eq!(events[1]["output_index"], 0);

    assert_eq!(events[2]["item_id"], "fc_0");
    assert_eq!(events[2]["delta"], r#"{"path":"#);
    assert_eq!(events[3]["delta"], r#""a.txt"}"#);

    let completed = &events[4]["response"];
    assert_eq!(completed["status"], "completed");
    assert_eq!(completed["output"][0]["arguments"], r#"{"path":"a.txt"}"#);
    assert_eq!(completed["usage"]["input_tokens"], 20);
    assert_eq!(completed["usage"]["output_tokens"], 6);
}

#[tokio::test]
async fn responses_stream_midstream_error_yields_response_failed() {
    let app = hermes_api::build_router(hermes_api::AppState {
        backend: Arc::new(MockBackend::text(vec![]).with_midstream_error(1)),
        auth: AuthConfig::open(),
    });
    let response = app
        .oneshot(responses_body(
            r#"{"model": "any", "input": "selam", "stream": true}"#,
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let raw = body_text(response).await;
    let events = parse_response_events(&raw);
    let types: Vec<&str> = events
        .iter()
        .map(|event| event["type"].as_str().unwrap())
        .collect();
    assert_eq!(
        types,
        vec!["response.created", "response.failed"],
        "hata sonrası akış response.failed ile kapanır"
    );
    let failed = &events[1]["response"];
    assert_eq!(failed["status"], "failed");
    assert_eq!(failed["error"]["code"], "api_error");
    assert!(
        failed["error"]["message"]
            .as_str()
            .unwrap()
            .contains("orta akış kopması")
    );
}

#[tokio::test]
async fn responses_stream_without_finish_is_failed() {
    let app = hermes_api::build_router(hermes_api::AppState {
        backend: Arc::new(MockBackend::text(vec![]).without_finish()),
        auth: AuthConfig::open(),
    });
    let response = app
        .oneshot(responses_body(
            r#"{"model": "any", "input": "selam", "stream": true}"#,
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let raw = body_text(response).await;
    let events = parse_response_events(&raw);
    let types: Vec<&str> = events
        .iter()
        .map(|event| event["type"].as_str().unwrap())
        .collect();
    assert_eq!(
        types,
        vec![
            "response.created",
            "response.output_text.delta",
            "response.output_text.delta",
            "response.output_text.delta",
            "response.failed",
        ]
    );
    assert_eq!(events[4]["response"]["status"], "failed");
    assert!(
        events[4]["response"]["error"]["message"]
            .as_str()
            .unwrap()
            .contains("terminal olayı olmadan")
    );
}

#[tokio::test]
async fn responses_rejects_missing_input_with_400() {
    let response = open_app_with(vec![])
        .oneshot(responses_body(r#"{"model": "m"}"#))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        body_json(response).await["error"]["type"],
        "invalid_request_error"
    );
}
