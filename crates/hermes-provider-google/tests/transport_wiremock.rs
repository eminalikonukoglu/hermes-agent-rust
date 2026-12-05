//! wiremock tabanlı Gemini transport sözleşme testleri — **gerçek API
//! çağrısı yoktur** (compatible crate'indeki test pattern'iyle aynı düzen).
//!
//! Kaplanan senaryolar:
//! (a) non-stream `:generateContent` 200 fixture → doğru `CompletionResponse`
//!     + istek gövdesi ve başlık biçimi (x-goog-api-key, endpoint yolu),
//! (b) stream: `:streamGenerateContent?alt=sse` SSE fixture → doğru sırada
//!     `StreamEvent` dizisi,
//! (c) 400 → `InvalidRequest`, 429 (RESOURCE_EXHAUSTED) → `RateLimited`,
//! (d) secret redaction: hata gövdesi API anahtarını yansıtırsa maskelenir.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use futures::StreamExt;
use hermes_core::{
    CompletionRequest, Message, ModelProvider, StopReason, StreamEvent, ToolCall, ToolSpec, Usage,
};
use hermes_provider_compatible::error::ProviderError;
use hermes_provider_google::{GEMINI_PROFILE, GeminiTransport};
use serde_json::{Value, json};
use wiremock::{Mock, MockServer, ResponseTemplate, matchers};

const API_KEY: &str = "AIzaSy-test-key-1234567890";

fn transport_at(base_url: String) -> GeminiTransport {
    // Gemini profilinin API kökü `/v1beta` soneki taşır; mock sunucu köküne
    // eklenir (base_url builder'ı profili BÜTÜNÜYLE ezer).
    GeminiTransport::with_api_key(&GEMINI_PROFILE, Some(API_KEY.to_string()))
        .with_base_url(format!("{base_url}/v1beta"))
}

fn sample_request() -> CompletionRequest {
    CompletionRequest::new(
        "gemini-3.8-flash",
        vec![
            Message::system("Sen bir yardımcısın."),
            Message::user("İstanbul'da hava nasıl?"),
        ],
    )
    .with_tools(vec![ToolSpec::new(
        "get_weather",
        "Şehir hava durumu",
        json!({ "type": "object", "properties": {} }),
    )])
    .with_max_output_tokens(256)
}

const NON_STREAM_FIXTURE: &str = r#"{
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
        "cachedContentTokenCount": 4
    },
    "modelVersion": "gemini-3.8-flash"
}"#;

const STREAM_BODY: &str = concat!(
    r#"data: {"modelVersion":"gemini-3.8-flash","candidates":[{"content":{"role":"model","parts":[{"text":"He"}]},"index":0}],"usageMetadata":{"promptTokenCount":12}}"#,
    "\n\n",
    r#"data: {"candidates":[{"content":{"role":"model","parts":[{"text":"llo"}]},"index":0}]}"#,
    "\n\n",
    r#"data: {"candidates":[{"content":{"role":"model","parts":[{"functionCall":{"name":"get_weather","args":{"city":"Paris"}}}]},"index":0}]}"#,
    "\n\n",
    r#"data: {"candidates":[{"content":{"role":"model","parts":[]},"finishReason":"STOP","index":0}],"usageMetadata":{"promptTokenCount":12,"candidatesTokenCount":5}}"#,
    "\n\n",
);

async fn mount_generate(server: &MockServer, template: ResponseTemplate) {
    Mock::given(matchers::method("POST"))
        .and(matchers::path(
            "/v1beta/models/gemini-3.8-flash:generateContent",
        ))
        .respond_with(template)
        .mount(server)
        .await;
}

async fn mount_stream(server: &MockServer, template: ResponseTemplate) {
    Mock::given(matchers::method("POST"))
        .and(matchers::path(
            "/v1beta/models/gemini-3.8-flash:streamGenerateContent",
        ))
        .and(matchers::query_param("alt", "sse"))
        .respond_with(template)
        .mount(server)
        .await;
}

async fn collect_stream(
    transport: &GeminiTransport,
    request: &CompletionRequest,
) -> Vec<Result<StreamEvent, anyhow::Error>> {
    let mut stream = transport.stream(request).await.unwrap();
    let mut items = Vec::new();
    while let Some(item) = stream.next().await {
        items.push(item);
    }
    items
}

#[tokio::test]
async fn non_stream_complete_parses_fixture_and_request_shape() {
    let server = MockServer::start().await;
    mount_generate(
        &server,
        ResponseTemplate::new(200)
            .insert_header("content-type", "application/json")
            .set_body_string(NON_STREAM_FIXTURE),
    )
    .await;

    let response = transport_at(server.uri())
        .complete(&sample_request())
        .await
        .unwrap();

    assert_eq!(response.model, Some("gemini-3.8-flash".to_string()));
    // Fixture functionCall part'ı taşıyor → canonical stop_reason ToolCalls.
    assert_eq!(response.stop_reason, StopReason::ToolCalls);
    assert_eq!(response.content, "Bakayım:");
    // Gemini id taşımaz → sentetik id.
    assert_eq!(
        response.tool_calls,
        vec![ToolCall::new(
            "call_0",
            "get_weather",
            r#"{"city":"Paris"}"#
        )]
    );
    assert_eq!(
        response.usage,
        Usage {
            input_tokens: 20,
            output_tokens: 7,
            cache_read_tokens: 4,
            ..Usage::default()
        }
    );

    let received = server.received_requests().await.unwrap_or_default();
    assert_eq!(received.len(), 1);
    // Gemini auth: x-goog-api-key başlığı.
    assert_eq!(
        received[0]
            .headers
            .get("x-goog-api-key")
            .and_then(|value| value.to_str().ok()),
        Some(API_KEY)
    );
    assert_eq!(
        received[0]
            .headers
            .get("accept")
            .and_then(|value| value.to_str().ok()),
        Some("application/json")
    );

    let body: Value = serde_json::from_slice(&received[0].body).unwrap();
    // systemInstruction ayrı alan; contents'ta system yok.
    assert_eq!(
        body["systemInstruction"]["parts"][0]["text"],
        "Sen bir yardımcısın."
    );
    let contents = body["contents"].as_array().unwrap();
    assert_eq!(contents.len(), 1);
    assert_eq!(contents[0]["role"], "user");
    assert_eq!(
        body["tools"][0]["functionDeclarations"][0]["name"],
        "get_weather"
    );
    assert_eq!(body["generationConfig"]["maxOutputTokens"], 256);
}

#[tokio::test]
async fn stream_emits_normalized_events_in_order() {
    let server = MockServer::start().await;
    mount_stream(
        &server,
        ResponseTemplate::new(200)
            .insert_header("content-type", "text/event-stream")
            .set_body_string(STREAM_BODY),
    )
    .await;

    let transport = transport_at(server.uri());
    let request = sample_request();
    let items = collect_stream(&transport, &request).await;
    let events: Vec<StreamEvent> = items.into_iter().map(|item| item.unwrap()).collect();

    assert_eq!(
        events,
        vec![
            StreamEvent::Start {
                model: Some("gemini-3.8-flash".to_string())
            },
            StreamEvent::TextDelta {
                delta: "He".to_string()
            },
            StreamEvent::TextDelta {
                delta: "llo".to_string()
            },
            StreamEvent::ToolCallDelta {
                index: 0,
                id: None,
                name: Some("get_weather".to_string()),
                arguments_fragment: Some("{\"city\":\"Paris\"}".to_string()),
            },
            StreamEvent::Finish {
                usage: Usage {
                    input_tokens: 12,
                    output_tokens: 5,
                    ..Usage::default()
                },
                // Akışta functionCall part'ı görüldü → ToolCalls.
                stop_reason: StopReason::ToolCalls,
            },
        ]
    );

    // Stream isteği alt=sse ile gider ve accept SSE'dir.
    let received = server.received_requests().await.unwrap_or_default();
    assert_eq!(
        received[0]
            .headers
            .get("accept")
            .and_then(|value| value.to_str().ok()),
        Some("text/event-stream")
    );
    assert!(received[0].url.as_str().contains("alt=sse"));
}

#[tokio::test]
async fn invalid_request_maps_to_invalid_request_error() {
    let server = MockServer::start().await;
    mount_generate(
        &server,
        ResponseTemplate::new(400).set_body_string(
            r#"{"error":{"code":400,"message":"Invalid JSON payload","status":"INVALID_ARGUMENT"}}"#,
        ),
    )
    .await;

    let err = transport_at(server.uri())
        .complete(&sample_request())
        .await
        .unwrap_err();
    let classified = err.downcast_ref::<ProviderError>().unwrap();
    match classified {
        ProviderError::InvalidRequest { message } => assert!(message.contains("Invalid JSON")),
        other => panic!("beklenmeyen hata: {other:?}"),
    }
}

#[tokio::test]
async fn rate_limited_maps_with_retry_after() {
    let server = MockServer::start().await;
    mount_generate(
        &server,
        ResponseTemplate::new(429)
            .insert_header("retry-after", "5")
            .set_body_string(
                r#"{"error":{"code":429,"message":"Resource exhausted","status":"RESOURCE_EXHAUSTED"}}"#,
            ),
    )
    .await;

    let err = transport_at(server.uri())
        .complete(&sample_request())
        .await
        .unwrap_err();
    let classified = err.downcast_ref::<ProviderError>().unwrap();
    match classified {
        ProviderError::RateLimited { retry_after, .. } => {
            assert_eq!(
                retry_after.as_ref().copied(),
                Some(std::time::Duration::from_secs(5))
            );
        }
        other => panic!("beklenmeyen hata: {other:?}"),
    }
}

#[tokio::test]
async fn server_error_is_retryable() {
    let server = MockServer::start().await;
    mount_generate(
        &server,
        ResponseTemplate::new(500)
            .set_body_string(r#"{"error":{"code":500,"message":"Internal error"}}"#),
    )
    .await;

    let err = transport_at(server.uri())
        .complete(&sample_request())
        .await
        .unwrap_err();
    let classified = err.downcast_ref::<ProviderError>().unwrap();
    assert!(matches!(
        classified,
        ProviderError::Server {
            status: Some(500),
            ..
        }
    ));
    assert!(classified.retryable());
}

#[tokio::test]
async fn api_key_never_leaks_into_error_message() {
    let server = MockServer::start().await;
    // Hata gövdesi, gönderdiğimiz anahtarı yansıtıyor: mesaj redaction'dan
    // geçmeli.
    mount_generate(
        &server,
        ResponseTemplate::new(401).set_body_string(format!(
            r#"{{"error":{{"code":401,"message":"API key {API_KEY} not valid"}}"}}"#
        )),
    )
    .await;

    let err = transport_at(server.uri())
        .complete(&sample_request())
        .await
        .unwrap_err();
    let message = err.to_string();
    assert!(!message.contains(API_KEY), "secret sızdı: {message}");
    assert!(message.contains("[REDACTED]"));
}

#[tokio::test]
async fn missing_api_key_omits_x_goog_api_key_header() {
    let server = MockServer::start().await;
    mount_generate(
        &server,
        ResponseTemplate::new(200)
            .insert_header("content-type", "application/json")
            .set_body_string(NON_STREAM_FIXTURE),
    )
    .await;

    let transport = GeminiTransport::with_api_key(&GEMINI_PROFILE, None)
        .with_base_url(format!("{}/v1beta", server.uri()));
    let response = transport.complete(&sample_request()).await.unwrap();
    assert_eq!(response.model, Some("gemini-3.8-flash".to_string()));

    let received = server.received_requests().await.unwrap_or_default();
    assert!(received[0].headers.get("x-goog-api-key").is_none());
}

#[tokio::test]
async fn identity_and_capabilities_follow_profile() {
    let transport = GeminiTransport::new(&GEMINI_PROFILE);
    assert_eq!(transport.id(), "gemini");
    let capabilities = transport.capabilities();
    assert!(capabilities.tool_calling);
    assert!(capabilities.streaming_tool_calls);
    assert!(capabilities.structured_output);
    assert!(!capabilities.parallel_tool_calls);
}
