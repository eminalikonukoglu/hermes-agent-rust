//! wiremock tabanlı gönderici sözleşme testleri — **gerçek ağ erişimi yok**.
//!
//! Kaplanan senaryolar (görev listesi):
//! * Telegram: URL (`/bot<token>/sendMessage`), User-Agent, gövde
//!   (`chat_id`, `text`, `reply_to_message_id`) + 429 `Retry-After`,
//! * Discord: URL + `wait=true`, gövde (`content`, `message_reference`),
//! * Slack: gövde (`channel`, `text`, `thread_ts`) + `ok` gövdesi,
//! * Generic webhook: HMAC-SHA256 imza doğrulaması (ham gövde üzerinden).

#![allow(clippy::unwrap_used, clippy::expect_used)]

use hermes_gateway::{
    DiscordWebhookSender, GatewayError, GenericWebhookSender, OutboundSender, OutgoingMessage,
    SlackWebhookSender, TelegramSender,
    hmac::{hmac_sha256, to_hex},
    sender::webhook::SIGNATURE_HEADER,
};
use wiremock::matchers::{body_partial_json, header, method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn message(text: &str) -> OutgoingMessage {
    OutgoingMessage::new("telegram", "42", text)
}

#[tokio::test]
async fn telegram_sends_to_bot_api_send_message() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/botSECRET-TOKEN/sendMessage"))
        .and(header(
            "user-agent",
            concat!("hermes-gateway/", env!("CARGO_PKG_VERSION")),
        ))
        .and(body_partial_json(serde_json::json!({
            "chat_id": "42",
            "text": "merhaba telegram"
        })))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "ok": true,
            "result": { "message_id": 9001 }
        })))
        .expect(1)
        .mount(&server)
        .await;

    let sender = TelegramSender::with_base_url("SECRET-TOKEN", server.uri());
    let receipt = sender.send(message("merhaba telegram")).await.unwrap();

    assert_eq!(receipt.message_id.as_deref(), Some("9001"));
    assert!(receipt.sent_at_ms > 0);
    server.verify().await;
}

#[tokio::test]
async fn telegram_maps_429_with_retry_after_header() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(429).insert_header("retry-after", "7"))
        .mount(&server)
        .await;

    let sender = TelegramSender::with_base_url("T", server.uri());
    let error = sender.send(message("selam")).await.unwrap_err();

    match error {
        GatewayError::RateLimited { retry_after_ms } => assert_eq!(retry_after_ms, 7_000),
        other => panic!("beklenmeyen hata: {other:?}"),
    }
}

#[tokio::test]
async fn telegram_sends_numeric_reply_thread() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(body_partial_json(
            serde_json::json!({ "reply_to_message_id": 71 }),
        ))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "ok": true,
            "result": { "message_id": 1 }
        })))
        .mount(&server)
        .await;

    let sender = TelegramSender::with_base_url("T", server.uri());
    let outgoing = OutgoingMessage {
        reply_to: Some("71".into()),
        ..message("yanıt")
    };
    sender.send(outgoing).await.unwrap();
    server.verify().await;
}

#[tokio::test]
async fn discord_posts_to_webhook_with_wait_flag() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(query_param("wait", "true"))
        .and(body_partial_json(serde_json::json!({
            "content": "merhaba discord",
            "allowed_mentions": { "parse": [] }
        })))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "id": "112233",
            "channel_id": "42"
        })))
        .expect(1)
        .mount(&server)
        .await;

    let sender = DiscordWebhookSender::new(format!("{}/webhooks/1/abc", server.uri()));
    let receipt = sender
        .send(OutgoingMessage::new("discord", "42", "merhaba discord"))
        .await
        .unwrap();

    assert_eq!(receipt.message_id.as_deref(), Some("112233"));
    server.verify().await;
}

#[tokio::test]
async fn discord_reply_carries_message_reference() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(body_partial_json(serde_json::json!({
            "message_reference": { "type": 19, "message_id": "99" }
        })))
        .respond_with(ResponseTemplate::new(204))
        .mount(&server)
        .await;

    let sender = DiscordWebhookSender::new(server.uri());
    let outgoing = OutgoingMessage {
        reply_to: Some("99".into()),
        ..OutgoingMessage::new("discord", "42", "yanıt")
    };
    let receipt = sender.send(outgoing).await.unwrap();
    // 204 gövdesiz: makbuz id'si yok.
    assert_eq!(receipt.message_id, None);
}

#[tokio::test]
async fn slack_posts_channel_text_and_thread() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(body_partial_json(serde_json::json!({
            "channel": "C0123",
            "text": "merhaba slack",
            "thread_ts": "1700.100"
        })))
        .respond_with(ResponseTemplate::new(200).set_body_string("ok"))
        .expect(1)
        .mount(&server)
        .await;

    let sender = SlackWebhookSender::new(server.uri());
    let outgoing = OutgoingMessage {
        reply_to: Some("1700.100".into()),
        ..OutgoingMessage::new("slack", "C0123", "merhaba slack")
    };
    let receipt = sender.send(outgoing).await.unwrap();
    assert_eq!(receipt.message_id, None);
    server.verify().await;
}

#[tokio::test]
async fn slack_rejects_non_ok_body() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200).set_body_string("invalid_payload"))
        .mount(&server)
        .await;

    let sender = SlackWebhookSender::new(server.uri());
    let error = sender
        .send(OutgoingMessage::new("slack", "C", "x"))
        .await
        .unwrap_err();
    assert!(matches!(error, GatewayError::Http { status: 200, .. }));
}

#[tokio::test]
async fn generic_webhook_signs_body_with_hmac() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(header("content-type", "application/json"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "message_id": "srv-1"
        })))
        .expect(1)
        .mount(&server)
        .await;

    let secret = b"soline-kupru".to_vec();
    let sender = GenericWebhookSender::with_secret(server.uri(), Some(secret.clone()))
        .with_extra_header("x-trace", "test-42");
    let receipt = sender
        .send(OutgoingMessage::new("webhook", "c-1", "imzalı gövde"))
        .await
        .unwrap();
    assert_eq!(receipt.message_id.as_deref(), Some("srv-1"));

    // Alınan ham gövde üzerinde imzayı bağımsız doğrula.
    let received = server.received_requests().await.unwrap();
    assert_eq!(received.len(), 1);
    let request = &received[0];

    let header_value = request
        .headers
        .get(SIGNATURE_HEADER)
        .map(|value| value.to_str().unwrap().to_owned())
        .expect("imza başlığı yok");
    let expected = format!("sha256={}", to_hex(&hmac_sha256(&secret, &request.body)));
    assert_eq!(header_value, expected);

    // Ek başlık taşındı.
    assert_eq!(
        request.headers.get("x-trace").unwrap().to_str().unwrap(),
        "test-42"
    );
    // Gövde sözleşmesi.
    let body: serde_json::Value = serde_json::from_slice(&request.body).unwrap();
    assert_eq!(body["chat_id"], serde_json::json!("c-1"));
    assert_eq!(body["text"], serde_json::json!("imzalı gövde"));
    assert_eq!(body["channel"], serde_json::json!("webhook"));
}

#[tokio::test]
async fn generic_webhook_without_secret_omits_signature() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&server)
        .await;

    let sender = GenericWebhookSender::new(server.uri());
    sender
        .send(OutgoingMessage::new("webhook", "c", "imzasız"))
        .await
        .unwrap();

    let received = server.received_requests().await.unwrap();
    assert!(received[0].headers.get(SIGNATURE_HEADER).is_none());
}
