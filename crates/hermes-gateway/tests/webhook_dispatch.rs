//! Inbound webhook dispatch testleri (HTTP-çerçevesiz; `hermes-api` axum
//! entegrasyonu ayrı ajanın alanıdır).
//!
//! Kaplanan senaryolar:
//! * dispatcher yol eşleme + 404 + alıcı hatası → 500,
//! * Telegram webhook: secret doğrulama + normalize → kanal,
//! * Generic webhook: HMAC doğrulama (yanlış imza → 401, doğru imza → kanal),
//! * `PushInboundSource` + `poll_pump`/`subscribe` uçtan uca akış.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::Arc;

use hermes_gateway::{
    GenericWebhook, InboundSource, PushInboundSource, SIGNATURE_HEADER, TelegramWebhook,
    WebhookDispatcher, WebhookReceiver, WebhookRequest, WebhookResponse, handler_fn,
    hmac::{hmac_sha256, to_hex},
};

fn request(path: &str, body: serde_json::Value) -> WebhookRequest {
    WebhookRequest {
        method: "POST".into(),
        path: path.into(),
        headers: vec![("content-type".into(), "application/json".into())],
        body: serde_json::to_vec(&body).unwrap(),
        query: None,
    }
}

fn telegram_update(text: &str) -> serde_json::Value {
    serde_json::json!({
        "message": {
            "message_id": 5,
            "from": { "id": 42 },
            "chat": { "id": 42 },
            "text": text
        }
    })
}

#[tokio::test]
async fn dispatcher_routes_by_prefix_reports_404_and_500() {
    let dispatcher = WebhookDispatcher::new();
    dispatcher.mount_fn(
        "/hooks/a",
        handler_fn(|req| async move {
            if req.body.is_empty() {
                return Ok(WebhookResponse::text("boş işlendi"));
            }
            Err::<WebhookResponse, _>(hermes_gateway::GatewayError::Other("patladı".into()))
        }),
    );

    // Eşleşme: boş gövde → handler Ok yolu.
    let ok = dispatcher
        .dispatch(WebhookRequest {
            method: "POST".into(),
            path: "/hooks/a".into(),
            headers: vec![],
            body: Vec::new(),
            query: None,
        })
        .await;
    assert_eq!(ok.status, 200);
    assert_eq!(ok.body, "boş işlendi");

    // Alıcı hatası → 500.
    let errored = dispatcher
        .dispatch(request("/hooks/a", serde_json::json!({"x": 1})))
        .await;
    assert_eq!(errored.status, 500);

    // Eşleşme yok → 404.
    let missing = dispatcher
        .dispatch(request("/hooks/other", serde_json::json!({})))
        .await;
    assert_eq!(missing.status, 404);

    assert_eq!(dispatcher.routes(), vec!["/hooks/a".to_owned()]);
}

#[tokio::test]
async fn telegram_webhook_requires_secret_when_configured() {
    let source = Arc::new(PushInboundSource::new("telegram", 8));
    let receiver = TelegramWebhook::new(Arc::clone(&source), Some("gizli-token".into()));

    // Secret yok → 401.
    let denied = receiver
        .handle(request("/hooks/telegram", telegram_update("selam")))
        .await
        .unwrap();
    assert_eq!(denied.status, 401);

    // Doğru secret → 200 + kanal.
    let mut accepted = request("/hooks/telegram", telegram_update("selam bot"));
    accepted.headers.push((
        "X-Telegram-Bot-Api-Secret-Token".into(),
        "gizli-token".into(),
    ));
    let response = receiver.handle(accepted).await.unwrap();
    assert_eq!(response.status, 200);

    let mut rx = source.subscribe().unwrap();
    let incoming = rx.recv().await.unwrap();
    assert_eq!(incoming.channel, "telegram");
    assert_eq!(incoming.text, "selam bot");
    assert_eq!(incoming.user_id, "42");
}

#[tokio::test]
async fn telegram_webhook_ignores_non_message_updates() {
    let source = Arc::new(PushInboundSource::new("telegram", 8));
    let receiver = TelegramWebhook::new(Arc::clone(&source), None);

    let response = receiver
        .handle(request(
            "/hooks/telegram",
            serde_json::json!({ "update_id": 1 }),
        ))
        .await
        .unwrap();
    assert_eq!(response.status, 200);
    assert!(response.body.contains("\"accepted\":false"));
}

#[tokio::test]
async fn generic_webhook_verifies_hmac_signature() {
    let source = Arc::new(PushInboundSource::new("webhook", 8));
    let receiver = GenericWebhook::new(Arc::clone(&source), b"paylasilan-sifre");

    let envelope = serde_json::json!({
        "channel": "ornek",
        "chat_id": "c1",
        "user_id": "u1",
        "text": "imzalı"
    });
    let body = serde_json::to_vec(&envelope).unwrap();

    // İmza yok → 401.
    let no_sig = WebhookRequest {
        method: "POST".into(),
        path: "/hooks/webhook".into(),
        headers: vec![],
        body: body.clone(),
        query: None,
    };
    assert_eq!(receiver.handle(no_sig).await.unwrap().status, 401);

    // Yanlış imza → 401.
    let bad = WebhookRequest {
        method: "POST".into(),
        path: "/hooks/webhook".into(),
        headers: vec![(SIGNATURE_HEADER.into(), "sha256=deadbeef".into())],
        body: body.clone(),
        query: None,
    };
    assert_eq!(receiver.handle(bad).await.unwrap().status, 401);

    // Doğru imza → 200 + normalize edilmiş mesaj kanalda.
    let signature = format!(
        "sha256={}",
        to_hex(&hmac_sha256(b"paylasilan-sifre", &body))
    );
    let good = WebhookRequest {
        method: "POST".into(),
        path: "/hooks/webhook".into(),
        headers: vec![(SIGNATURE_HEADER.into(), signature)],
        body,
        query: None,
    };
    let response = receiver.handle(good).await.unwrap();
    assert_eq!(response.status, 200);

    let mut rx = source.subscribe().unwrap();
    let incoming = rx.recv().await.unwrap();
    assert_eq!(incoming.channel, "ornek");
    assert_eq!(incoming.text, "imzalı");
}

#[tokio::test]
async fn dispatcher_mounts_platform_receivers_end_to_end() {
    let source = Arc::new(PushInboundSource::new("telegram", 8));
    let dispatcher = WebhookDispatcher::new();
    dispatcher.mount(TelegramWebhook::new(Arc::clone(&source), None));

    let response = dispatcher
        .dispatch(request("/hooks/telegram", telegram_update("merhaba")))
        .await;
    assert_eq!(response.status, 200);

    let mut rx = source.subscribe().unwrap();
    let incoming = rx.recv().await.unwrap();
    assert_eq!(incoming.text, "merhaba");
}
