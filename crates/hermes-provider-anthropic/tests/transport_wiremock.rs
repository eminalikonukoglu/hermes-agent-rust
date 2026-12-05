//! wiremock tabanlı Anthropic transport sözleşme testleri — **gerçek API
//! çağrısı yoktur** (compatible crate'indeki test pattern'iyle aynı düzen).
//!
//! Kaplanan senaryolar:
//! (a) non-stream 200 fixture → doğru `CompletionResponse` + istek gövdesi
//!     ve başlık biçimi (x-api-key, anthropic-version),
//! (b) stream: SSE fixture → doğru sırada `StreamEvent` dizisi,
//! (c) 401 → `Auth`, 429 + Retry-After → `RateLimited`, 529 → `Server`,
//! (d) secret redaction: hata gövdesi API anahtarını yansıtırsa maskelenir.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use futures::StreamExt;
use hermes_core::{
    CompletionRequest, Message, ModelProvider, StopReason, StreamEvent, ToolCall, ToolSpec, Usage,
};
use hermes_provider_anthropic::{ANTHROPIC_PROFILE, AnthropicTransport};
use hermes_provider_compatible::error::ProviderError;
use serde_json::{Value, json};
use wiremock::{MockServer, ResponseTemplate};

const API_KEY: &str = "sk-ant-test-key-123";

fn transport_at(base_url: String) -> AnthropicTransport {
    AnthropicTransport::with_api_key(&ANTHROPIC_PROFILE, Some(API_KEY.to_string()))
        .with_base_url(base_url)
}

const NON_STREAM_FIXTURE: &str = r#"{
    "id": "msg_123",
    "type": "message",
    "role": "assistant",
    "model": "claude-sonnet-4-6",
    "content": [
        { "type": "text", "text": "Bakayım:" },
        { "type": "tool_use", "id": "toolu_9", "name": "get_weather", "input": { "city": "Paris" } }
    ],
    "stop_reason": "tool_use",
    "usage": { "input_tokens": 20, "output_tokens": 7, "cache_read_input_tokens": 4 }
}"#;

const STREAM_BODY: &str = concat!(
    r#"event: message_start"#,
    "\n",
    r#"data: {"type":"message_start","message":{"model":"claude-sonnet-4-6","usage":{"input_tokens":12}}}"#,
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
    r#"data: {"type":"content_block_delta","index":1,"delta":{"type":"input_json_delta","partial_json":"{\"city\":"}}"#,
    "\n\n",
    r#"event: content_block_delta"#,
    "\n",
    r#"data: {"type":"content_block_delta","index":1,"delta":{"type":"input_json_delta","partial_json":"\"Paris\"}"}}"#,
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

fn sample_request() -> CompletionRequest {
    CompletionRequest::new(
        "claude-sonnet-4-6",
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

async fn mount_response(server: &MockServer, template: ResponseTemplate) {
    wiremock::Mock::given(wiremock::matchers::method("POST"))
        .and(wiremock::matchers::path("/v1/messages"))
        .respond_with(template)
        .mount(server)
        .await;
}

async fn collect_stream(
    transport: &AnthropicTransport,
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
    mount_response(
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

    assert_eq!(response.model, Some("claude-sonnet-4-6".to_string()));
    assert_eq!(response.stop_reason, StopReason::ToolCalls);
    assert_eq!(response.content, "Bakayım:");
    assert_eq!(
        response.tool_calls,
        vec![ToolCall::new(
            "toolu_9",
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
    // Anthropic auth: Authorization DEĞİL, x-api-key + anthropic-version.
    assert_eq!(
        received[0]
            .headers
            .get("x-api-key")
            .and_then(|value| value.to_str().ok()),
        Some(API_KEY)
    );
    assert_eq!(
        received[0]
            .headers
            .get("anthropic-version")
            .and_then(|value| value.to_str().ok()),
        Some("2023-06-01")
    );
    assert_eq!(
        received[0]
            .headers
            .get("accept")
            .and_then(|value| value.to_str().ok()),
        Some("application/json")
    );

    let body: Value = serde_json::from_slice(&received[0].body).unwrap();
    assert_eq!(body["model"], "claude-sonnet-4-6");
    // system ayrı üst-alanda; mesaj dizisinde yalnızca user.
    assert_eq!(body["system"], "Sen bir yardımcısın.");
    let messages = body["messages"].as_array().unwrap();
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0]["role"], "user");
    assert_eq!(body["max_tokens"], 256);
    assert_eq!(body["tools"][0]["input_schema"]["type"], "object");
}

#[tokio::test]
async fn stream_emits_normalized_events_in_order() {
    let server = MockServer::start().await;
    mount_response(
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
                model: Some("claude-sonnet-4-6".to_string())
            },
            StreamEvent::TextDelta {
                delta: "He".to_string()
            },
            StreamEvent::TextDelta {
                delta: "llo".to_string()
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
                arguments_fragment: Some("{\"city\":".to_string()),
            },
            StreamEvent::ToolCallDelta {
                index: 1,
                id: None,
                name: None,
                arguments_fragment: Some("\"Paris\"}".to_string()),
            },
            StreamEvent::Finish {
                usage: Usage {
                    input_tokens: 12,
                    output_tokens: 5,
                    ..Usage::default()
                },
                stop_reason: StopReason::ToolCalls,
            },
        ]
    );

    // Stream isteğinde istek gövdesi stream:true taşır ve accept SSE'dir.
    let received = server.received_requests().await.unwrap_or_default();
    let body: Value = serde_json::from_slice(&received[0].body).unwrap();
    assert_eq!(body["stream"], true);
    assert_eq!(
        received[0]
            .headers
            .get("accept")
            .and_then(|value| value.to_str().ok()),
        Some("text/event-stream")
    );
}

#[tokio::test]
async fn unauthorized_maps_to_auth_error() {
    let server = MockServer::start().await;
    mount_response(
        &server,
        ResponseTemplate::new(401).set_body_string(
            r#"{"type":"error","error":{"type":"authentication_error","message":"invalid x-api-key"}}"#,
        ),
    )
    .await;

    let err = transport_at(server.uri())
        .complete(&sample_request())
        .await
        .unwrap_err();
    let classified = err.downcast_ref::<ProviderError>().unwrap();
    match classified {
        ProviderError::Auth { message } => assert!(message.contains("invalid x-api-key")),
        other => panic!("beklenmeyen hata: {other:?}"),
    }
}

#[tokio::test]
async fn rate_limited_maps_with_retry_after() {
    let server = MockServer::start().await;
    mount_response(
        &server,
        ResponseTemplate::new(429)
            .insert_header("retry-after", "7")
            .set_body_string(
                r#"{"type":"error","error":{"type":"rate_limit_error","message":"slow down"}}"#,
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
                Some(std::time::Duration::from_secs(7))
            );
        }
        other => panic!("beklenmeyen hata: {other:?}"),
    }
}

#[tokio::test]
async fn overloaded_maps_to_retryable_server_error() {
    let server = MockServer::start().await;
    mount_response(
        &server,
        ResponseTemplate::new(529).set_body_string(
            r#"{"type":"error","error":{"type":"overloaded_error","message":"Overloaded"}}"#,
        ),
    )
    .await;

    let err = transport_at(server.uri())
        .complete(&sample_request())
        .await
        .unwrap_err();
    let classified = err.downcast_ref::<ProviderError>().unwrap();
    match classified {
        ProviderError::Server { status, .. } => {
            assert_eq!(status.as_ref().copied(), Some(529));
        }
        other => panic!("beklenmeyen hata: {other:?}"),
    }
    assert!(classified.retryable());
}

#[tokio::test]
async fn api_key_never_leaks_into_error_message() {
    let server = MockServer::start().await;
    // Hata gövdesi, gönderdiğimiz anahtarı yansıtıyor (bazı gateway'ler böyle
    // yapar): mesaj redaction'dan geçmeli.
    mount_response(
        &server,
        ResponseTemplate::new(401).set_body_string(format!(
            r#"{{"error":{{"message":"key {API_KEY} is invalid"}}}}"#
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
async fn missing_api_key_omits_x_api_key_header() {
    let server = MockServer::start().await;
    mount_response(
        &server,
        ResponseTemplate::new(200)
            .insert_header("content-type", "application/json")
            .set_body_string(NON_STREAM_FIXTURE),
    )
    .await;

    let transport =
        AnthropicTransport::with_api_key(&ANTHROPIC_PROFILE, None).with_base_url(server.uri());
    let response = transport.complete(&sample_request()).await.unwrap();
    assert_eq!(response.model, Some("claude-sonnet-4-6".to_string()));

    let received = server.received_requests().await.unwrap_or_default();
    assert!(received[0].headers.get("x-api-key").is_none());
}

#[tokio::test]
async fn identity_and_capabilities_follow_profile() {
    let transport = AnthropicTransport::new(&ANTHROPIC_PROFILE);
    assert_eq!(transport.id(), "anthropic");
    let capabilities = transport.capabilities();
    assert!(capabilities.tool_calling);
    assert!(capabilities.streaming_tool_calls);
    assert!(!capabilities.structured_output);
}
