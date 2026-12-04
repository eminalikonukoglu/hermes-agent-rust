//! wiremock tabanlı transport sözleşme testleri — **gerçek API çağrısı yoktur**.
//!
//! Kaplanan senaryolar (Ajan #14 görev listesi madde 3):
//! (a) non-stream 200 fixture → doğru `CompletionResponse` + istek gövdesi biçimi,
//! (b) stream: birden çok chunk (metin delta, parçalı tool çağrısı, usage'lı son
//!     chunk) → doğru sırada `StreamEvent` dizisi,
//! (c) 401 → `Auth`, (d) 429 → `RateLimited` (+ `Retry-After`),
//! (e) sözleşme kenar durumları: anahtarsız istek, 500, bağlam taşması,
//!     JSON-olmayan akış verisi, keepalive yığını.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use futures::StreamExt;
use serde_json::{Value, json};
use wiremock::{MockServer, ResponseTemplate};

use hermes_provider_compatible::{
    CompatibleTransport, CompletionRequest, Message, ModelProvider, ProviderCapabilities,
    ProviderError, StopReason, StreamEvent, ToolCall, ToolSpec,
};

const API_KEY: &str = "sk-test-compatible-123";

fn capabilities() -> ProviderCapabilities {
    ProviderCapabilities {
        tool_calling: true,
        parallel_tool_calls: true,
        streaming_tool_calls: true,
        vision: true,
        audio_input: false,
        structured_output: true,
        prompt_caching: true,
        max_context_tokens: Some(128_000),
    }
}

fn transport_at(base_url: String) -> CompatibleTransport {
    CompatibleTransport::for_endpoint(base_url, Some(API_KEY.to_string()), capabilities())
}

fn sample_request() -> CompletionRequest {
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

const NON_STREAM_FIXTURE: &str = r#"{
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
        "prompt_tokens_details": { "cached_tokens": 8 }
    }
}"#;

/// Metin delta + parçalı tool çağrısı + usage'lı kapanış içeren örnek SSE gövdesi.
const STREAM_BODY: &str = concat!(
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
    r#"data: {"model":"gpt-4o-mini","choices":[],"usage":{"prompt_tokens":12,"completion_tokens":5,"prompt_tokens_details":{"cached_tokens":4}}}"#,
    "\n\n",
    "data: [DONE]\n\n",
);

fn expected_stream_events() -> Vec<StreamEvent> {
    use hermes_provider_compatible::Usage;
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
                cache_read_tokens: 4,
                ..Usage::default()
            },
            stop_reason: StopReason::ToolCalls,
        },
    ]
}

async fn mount_response(server: &MockServer, template: ResponseTemplate) {
    wiremock::Mock::given(wiremock::matchers::method("POST"))
        .and(wiremock::matchers::path("/chat/completions"))
        .respond_with(template)
        .mount(server)
        .await;
}

async fn collect_stream(
    transport: &CompatibleTransport,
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

    assert_eq!(response.model, Some("gpt-4o-mini".to_string()));
    assert_eq!(response.stop_reason, StopReason::ToolCalls);
    assert_eq!(response.content, "Bugün hava güneşli.");
    assert_eq!(
        response.tool_calls,
        vec![ToolCall::new(
            "call_9",
            "get_weather",
            r#"{"city":"Paris"}"#
        )]
    );
    assert_eq!(
        response.usage,
        hermes_provider_compatible::Usage {
            input_tokens: 20,
            output_tokens: 7,
            cache_read_tokens: 8,
            ..hermes_provider_compatible::Usage::default()
        }
    );

    let received = server.received_requests().await.unwrap_or_default();
    assert_eq!(received.len(), 1);
    assert_eq!(
        received[0]
            .headers
            .get("authorization")
            .and_then(|value| value.to_str().ok()),
        Some(format!("Bearer {API_KEY}").as_str())
    );
    assert_eq!(
        received[0]
            .headers
            .get("accept")
            .and_then(|value| value.to_str().ok()),
        Some("application/json")
    );

    let body: Value = serde_json::from_slice(&received[0].body).unwrap();
    assert_eq!(body["model"], "gpt-4o-mini");
    assert_eq!(body["stream"], false);
    assert!(body.get("stream_options").is_none());
    assert_eq!(body["messages"].as_array().unwrap().len(), 4);
    assert_eq!(body["messages"][3]["role"], "tool");
    assert_eq!(body["messages"][3]["tool_call_id"], "call_1");
    assert_eq!(
        body["messages"][2]["tool_calls"][0]["function"]["name"],
        "get_weather"
    );
    assert_eq!(
        body["messages"][2]["tool_calls"][0]["function"]["arguments"],
        r#"{"city":"İstanbul"}"#
    );
    assert_eq!(body["tools"][0]["function"]["name"], "get_weather");
    assert_eq!(body["max_tokens"], 256);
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
    assert_eq!(events, expected_stream_events());

    let received = server.received_requests().await.unwrap_or_default();
    let body: Value = serde_json::from_slice(&received[0].body).unwrap();
    assert_eq!(body["stream"], true);
    assert_eq!(body["stream_options"]["include_usage"], true);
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
            r#"{"error":{"message":"Invalid API key provided","type":"invalid_request_error"}}"#,
        ),
    )
    .await;

    let err = transport_at(server.uri())
        .complete(&sample_request())
        .await
        .unwrap_err();
    let classified = err.downcast_ref::<ProviderError>().unwrap();
    match classified {
        ProviderError::Auth { message } => assert!(message.contains("Invalid API key")),
        other => panic!("beklenmeyen hata: {other:?}"),
    }
}

#[tokio::test]
async fn rate_limited_maps_to_rate_limited_with_retry_after() {
    let server = MockServer::start().await;
    mount_response(
        &server,
        ResponseTemplate::new(429)
            .insert_header("retry-after", "7")
            .set_body_string(r#"{"error":{"message":"Rate limit reached"}}"#),
    )
    .await;

    let transport = transport_at(server.uri());
    let err = transport.complete(&sample_request()).await.unwrap_err();
    let classified = err.downcast_ref::<ProviderError>().unwrap();
    match classified {
        ProviderError::RateLimited { retry_after, .. } => {
            assert_eq!(*retry_after, Some(std::time::Duration::from_secs(7)));
        }
        other => panic!("beklenmeyen hata: {other:?}"),
    }
    // Stream yolunda da hataya dönüşmeli (akış başlamadan → Result::Err).
    let stream_err = match transport.stream(&sample_request()).await {
        Err(err) => err,
        Ok(_) => panic!("akış kurulumunun 429'da hatayla dönmesi beklenir"),
    };
    assert!(matches!(
        stream_err.downcast_ref::<ProviderError>(),
        Some(ProviderError::RateLimited {
            retry_after: Some(_),
            ..
        })
    ));
}

#[tokio::test]
async fn server_error_is_transient_and_retryable() {
    let server = MockServer::start().await;
    mount_response(
        &server,
        ResponseTemplate::new(503).set_body_string(r#"{"error":{"message":"overloaded"}}"#),
    )
    .await;

    let err = transport_at(server.uri())
        .complete(&sample_request())
        .await
        .unwrap_err();
    let classified = err.downcast_ref::<ProviderError>().unwrap();
    match classified {
        ProviderError::Server { status, .. } => assert_eq!(*status, Some(503)),
        other => panic!("beklenmeyen hata: {other:?}"),
    }
    assert!(classified.retryable());
}

#[tokio::test]
async fn context_overflow_is_detected_from_400_body() {
    let server = MockServer::start().await;
    mount_response(
        &server,
        ResponseTemplate::new(400).set_body_string(
            r#"{"error":{"message":"This model's maximum context length is 8192 tokens, however you requested 9000 tokens"}}"#,
        ),
    )
    .await;

    let err = transport_at(server.uri())
        .complete(&sample_request())
        .await
        .unwrap_err();
    let classified = err.downcast_ref::<ProviderError>().unwrap();
    assert!(matches!(classified, ProviderError::ContextOverflow { .. }));
    assert!(!classified.retryable());
}

#[tokio::test]
async fn non_json_stream_data_surfaces_as_error_item() {
    let server = MockServer::start().await;
    mount_response(
        &server,
        ResponseTemplate::new(200)
            .insert_header("content-type", "text/event-stream")
            .set_body_string("data: gateway maintenance page\n\n"),
    )
    .await;

    let items = collect_stream(&transport_at(server.uri()), &sample_request()).await;
    match items.as_slice() {
        [Err(err)] => {
            assert!(err.to_string().contains("JSON"));
        }
        other => panic!("beklenmeyen öğe dizisi: {other:?}"),
    }
}

#[tokio::test]
async fn keepalive_flood_surfaces_as_degraded_error_item() {
    let server = MockServer::start().await;
    mount_response(
        &server,
        ResponseTemplate::new(200)
            .insert_header("content-type", "text/event-stream")
            .set_body_string("data: \n\n".repeat(48)),
    )
    .await;

    let items = collect_stream(&transport_at(server.uri()), &sample_request()).await;
    match items.as_slice() {
        [Err(err)] => assert!(err.to_string().contains("degraded gateway")),
        other => panic!("beklenmeyen öğe dizisi: {other:?}"),
    }
}

#[tokio::test]
async fn missing_api_key_omits_authorization_header() {
    let server = MockServer::start().await;
    mount_response(
        &server,
        ResponseTemplate::new(200)
            .insert_header("content-type", "application/json")
            .set_body_string(NON_STREAM_FIXTURE),
    )
    .await;

    let transport = CompatibleTransport::for_endpoint(server.uri(), None, capabilities());
    let response = transport.complete(&sample_request()).await.unwrap();
    assert_eq!(response.model, Some("gpt-4o-mini".to_string()));

    let received = server.received_requests().await.unwrap_or_default();
    assert!(received[0].headers.get("authorization").is_none());
}

#[tokio::test]
async fn identity_and_capabilities_follow_constructor() {
    let profiled = CompatibleTransport::new(&hermes_provider_compatible::OPENAI_PROFILE);
    assert_eq!(profiled.id(), "openai");
    assert!(profiled.capabilities().streaming_tool_calls);
    assert!(profiled.capabilities().audio_input);

    let runtime = CompatibleTransport::for_endpoint("http://localhost/v1", None, capabilities());
    assert_eq!(runtime.id(), "openai-compatible");
    assert!(runtime.capabilities().max_context_tokens.is_some());
}
