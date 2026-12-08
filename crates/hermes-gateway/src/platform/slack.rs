//! Slack platform adapter'ı (Events API + Web API; feature `slack`).
//!
//! Referans: Slack Events API resmî şeması + base-hermes `plugins/platforms/
//! slack` davranışı (SDK istemci; imza doğrulaması SDK içinde `v0:{ts}:{body}`
//! HMAC-SHA256 şemasıyla yapılır — burada elle uygulanır).
//!
//! * **Gelen (Events API):** [`SlackEventsWebhook`]
//!   - `url_verification` handshake: `{"challenge": "…"}` yanıtı (imzalı
//!     istek; doğrulama ÖNCE yapılır),
//!   - `event_callback`: [`crate::payload::slack::parse`] ile normalize,
//!   - imza: `X-Slack-Signature: v0=<hex>` = HMAC-SHA256(`v0:{ts}:{body}`),
//!     5 dakikadan eski timestamp reddedilir (replay penceresi).
//! * **Giden:** [`SlackApiSender`] — Web API `chat.postMessage`
//!   (`Authorization: Bearer {bot_token}`; `ok:true` → `ts` makbuz id'si).
//!   Legacy incoming-webhook göndericisi de kullanılabilir
//!   ([`crate::sender::slack::SlackWebhookSender`]).
//!
//! SDK yok: istemci elle `reqwest` + serde ile yazılır.

use std::sync::Arc;

use async_trait::async_trait;
use serde::Deserialize;
use serde_json::{Value, json};
use tracing::warn;

use crate::adapter::{InboundSource, PushInboundSource};
use crate::error::GatewayError;
use crate::inbound::{WebhookReceiver, WebhookRequest, WebhookResponse};
use crate::platform::{PlatformAdapter, default_bucket};
use crate::rate_limit::TokenBucket;
use crate::reliable::ReliableOutboundSender;
use crate::sender::hmac;
use crate::sender::{DeliveryReceipt, OutboundSender, default_http_client, retry_after_header};
use crate::util::now_unix_ms;

/// Slack Web API kökü.
const DEFAULT_API_BASE: &str = "https://slack.com";
/// İmza timestamp penceresi (saniye) — resmî öneri 5 dk.
const SIGNATURE_WINDOW_SECS: u64 = 300;

/// Slack adapter yapılandırması.
#[derive(Debug, Clone, Deserialize)]
pub struct SlackConfig {
    /// App signing secret (Events API imza doğrulaması; ZORUNLU — yoksa
    /// alıcı kurulmaz, "her imzayı kabul et" yolu yoktur).
    pub signing_secret: String,
    /// Bot token (`chat.postMessage`; `None` → yalnız gelen kullanılabilir).
    #[serde(default)]
    pub bot_token: Option<String>,
    /// Web API kökü (testler için).
    #[serde(default)]
    pub api_base: Option<String>,
    /// Rate limit bucket kapasitesi (varsayılan: platform tablosu).
    #[serde(default)]
    pub capacity: Option<u32>,
    /// Rate limit ortalama hızı — dakikada mesaj (varsayılan: platform tablosu).
    #[serde(default)]
    pub per_minute: Option<f64>,
}

/// Slack Events API webhook alıcısı (`/hooks/slack`).
pub struct SlackEventsWebhook {
    source: Arc<PushInboundSource>,
    signing_secret: Vec<u8>,
}

impl std::fmt::Debug for SlackEventsWebhook {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SlackEventsWebhook").finish_non_exhaustive()
    }
}

impl SlackEventsWebhook {
    /// İmza zorunlu alıcı.
    #[must_use]
    pub fn new(source: Arc<PushInboundSource>, signing_secret: impl Into<Vec<u8>>) -> Self {
        Self {
            source,
            signing_secret: signing_secret.into(),
        }
    }

    /// `v0:{timestamp}:{body}` HMAC-SHA256 → `v0=<hex>` başlık doğrulaması.
    /// Timestamp penceresi dışı istekler de reddedilir (replay).
    fn verify_signature(&self, request: &WebhookRequest) -> bool {
        let Some(timestamp) = request.header("x-slack-request-timestamp") else {
            return false;
        };
        let Ok(timestamp_secs) = timestamp.trim().parse::<u64>() else {
            return false;
        };
        let now = now_unix_ms() / 1000;
        if timestamp_secs.abs_diff(now) > SIGNATURE_WINDOW_SECS {
            return false;
        }
        let Some(signature) = request.header("x-slack-signature") else {
            return false;
        };
        let Some(hex_digest) = signature.strip_prefix("v0=") else {
            return false;
        };
        let signed_payload = format!("v0:{timestamp}:{}", String::from_utf8_lossy(&request.body));
        let expected_hex = hmac::to_hex(&hmac::hmac_sha256(
            &self.signing_secret,
            signed_payload.as_bytes(),
        ));
        hmac::verify_constant_time(
            expected_hex.as_bytes(),
            hex_digest.to_ascii_lowercase().as_bytes(),
        )
    }
}

#[async_trait]
impl WebhookReceiver for SlackEventsWebhook {
    fn route(&self) -> &str {
        "/hooks/slack"
    }

    async fn handle(&self, request: WebhookRequest) -> Result<WebhookResponse, GatewayError> {
        if !self.verify_signature(&request) {
            return Ok(WebhookResponse::unauthorized());
        }
        let envelope = match crate::inbound::parse_json_body(&request) {
            Ok(value) => value,
            Err(response) => return Ok(response),
        };

        match envelope.get("type").and_then(Value::as_str) {
            Some("url_verification") => {
                // Handshake: challenge birebir yansıtılır.
                let challenge = envelope
                    .get("challenge")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                Ok(WebhookResponse::ok(
                    serde_json::to_string(&json!({ "challenge": challenge }))
                        .unwrap_or_else(|_| "{}".into()),
                ))
            }
            Some("event_callback") => {
                match crate::payload::slack::parse(&envelope) {
                    Ok(Some(message)) => {
                        // Kuyruk kapalıysa Slack yeniden gönderebilir; 500
                        // dönmek retry'ı platforma bırakır (at-least-once).
                        self.source
                            .sender()
                            .send(message)
                            .await
                            .map(|_| WebhookResponse::ok(r#"{"ok":true}"#))
                            .map_err(|_| GatewayError::Other("slack arabelleği kapandı".into()))
                    }
                    Ok(None) => Ok(WebhookResponse::ok(
                        r#"{"ok":false,"reason":"non-message event"}"#,
                    )),
                    Err(error) => {
                        // Şema ihlali: yeniden deneme getirmeyen 200 + açıklama
                        // (Slack non-2xx'i yeniden dener; bozuk zarf için
                        // retry fırtınası istemeyiz).
                        warn!(error = %error, "slack zarfı normalize edilemedi");
                        Ok(WebhookResponse::ok(
                            r#"{"ok":false,"reason":"unparsable envelope"}"#,
                        ))
                    }
                }
            }
            _ => Ok(WebhookResponse::ok(
                r#"{"ok":false,"reason":"unknown type"}"#,
            )),
        }
    }
}

/// Slack Web API `chat.postMessage` göndericisi.
#[derive(Debug, Clone)]
pub struct SlackApiSender {
    http: reqwest::Client,
    api_base: String,
    bot_token: String,
}

impl SlackApiSender {
    /// Varsayılan API kökü + istemci.
    #[must_use]
    pub fn new(bot_token: impl Into<String>) -> Self {
        Self::with_base_url(bot_token, DEFAULT_API_BASE, default_http_client())
    }

    /// Kök + istemci dışarıdan verilir (testler: wiremock).
    #[must_use]
    pub fn with_base_url(
        bot_token: impl Into<String>,
        api_base: impl Into<String>,
        http: reqwest::Client,
    ) -> Self {
        Self {
            http,
            api_base: api_base.into().trim_end_matches('/').to_owned(),
            bot_token: bot_token.into(),
        }
    }

    /// İstek gövdesi sözleşmesi (testlerin doğruladığı).
    #[must_use]
    pub fn build_body(message: &crate::message::OutgoingMessage) -> Value {
        let mut body = json!({
            "channel": message.chat_id,
            "text": message.text,
        });
        if let Some(thread) = &message.reply_to {
            body["thread_ts"] = json!(thread);
        }
        body
    }
}

#[async_trait]
impl OutboundSender for SlackApiSender {
    fn channel(&self) -> &str {
        "slack"
    }

    async fn send(
        &self,
        message: crate::message::OutgoingMessage,
    ) -> Result<DeliveryReceipt, GatewayError> {
        let url = format!("{}/api/chat.postMessage", self.api_base);
        let response = self
            .http
            .post(&url)
            .bearer_auth(&self.bot_token)
            .json(&Self::build_body(&message))
            .send()
            .await
            .map_err(|err| GatewayError::Network(err.to_string()))?;

        let status = response.status().as_u16();
        let retry_after = retry_after_header(&response);
        let body = response
            .text()
            .await
            .map_err(|err| GatewayError::Network(err.to_string()))?;
        // Slack Web API hataları 200 + {"ok":false} döner; 429 dışı HTTP
        // hatası üst katman için ayrıştırılamaz.
        if status == 429 {
            let retry_after_ms = retry_after
                .and_then(|value| value.trim().parse::<u64>().ok())
                .unwrap_or(1)
                .saturating_mul(1_000);
            return Err(GatewayError::RateLimited { retry_after_ms });
        }
        let payload: Value = serde_json::from_str(&body)?;
        if payload.get("ok").and_then(Value::as_bool) != Some(true) {
            let error = payload
                .get("error")
                .and_then(Value::as_str)
                .unwrap_or("bilinmeyen")
                .to_owned();
            return Err(GatewayError::Http {
                status,
                message: error,
            });
        }
        Ok(DeliveryReceipt {
            message_id: payload.get("ts").and_then(Value::as_str).map(str::to_owned),
            sent_at_ms: now_unix_ms(),
        })
    }
}

/// Slack adapter: Events API webhook + Web API gönderici.
pub struct SlackAdapter {
    source: Arc<PushInboundSource>,
    webhook: SlackEventsWebhook,
    sender: Arc<ReliableOutboundSender>,
}

impl std::fmt::Debug for SlackAdapter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SlackAdapter")
            .field("channel", &"slack")
            .finish()
    }
}

impl SlackAdapter {
    /// Yapılandırmadan kurar.
    ///
    /// # Hatalar
    /// [`GatewayError::Config`] — signing secret boş.
    pub fn new(config: SlackConfig) -> Result<Self, GatewayError> {
        Self::with_parts(config, default_http_client())
    }

    /// HTTP istemcisi dışarıdan verilir (testler).
    ///
    /// # Hatalar
    /// [`GatewayError::Config`] — signing secret boş.
    pub fn with_parts(config: SlackConfig, http: reqwest::Client) -> Result<Self, GatewayError> {
        if config.signing_secret.trim().is_empty() {
            return Err(GatewayError::Config("signing_secret boş".into()));
        }
        let source = Arc::new(PushInboundSource::new("slack", 64));
        let webhook = SlackEventsWebhook::new(Arc::clone(&source), config.signing_secret.clone());
        let transport: Arc<dyn OutboundSender> = match config.bot_token.clone() {
            Some(token) if !token.trim().is_empty() => {
                let api_base = config
                    .api_base
                    .clone()
                    .unwrap_or_else(|| DEFAULT_API_BASE.into());
                Arc::new(SlackApiSender::with_base_url(token, api_base, http))
            }
            // Bot token'sız kurulum: giden yalnız general-webhook seviyesinde
            // mümkün; adapter sender'ı Config hatasıyla reddeder.
            _ => {
                return Err(GatewayError::Config(
                    "slack bot_token zorunlu (chat.postMessage)".into(),
                ));
            }
        };
        let default = default_bucket("slack");
        let sender = Arc::new(ReliableOutboundSender::new(
            transport,
            TokenBucket::new(
                config.capacity.unwrap_or(default.capacity() as u32),
                config.per_minute.unwrap_or(default.per_minute()),
            ),
            crate::delivery::RetryPolicy::default(),
        ));
        Ok(Self {
            source,
            webhook,
            sender,
        })
    }
}

#[async_trait]
impl PlatformAdapter for SlackAdapter {
    fn channel(&self) -> &str {
        "slack"
    }

    fn webhook(&self) -> Option<&dyn WebhookReceiver> {
        Some(&self.webhook)
    }

    fn source(&self) -> Option<Arc<dyn InboundSource>> {
        Some(self.source.clone())
    }

    fn sender(&self) -> Arc<dyn OutboundSender> {
        self.sender.clone()
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use crate::adapter::PushInboundSource;
    use crate::identity::DefaultIdentityResolver;
    use tokio_util::sync::CancellationToken;
    use wiremock::matchers::{bearer_token, body_partial_json, method};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    const SECRET: &str = "test-signing-secret";

    /// Slack imza başlığı üretir (testin kendi bağımsız hesabı).
    fn signature(timestamp: u64, body: &[u8]) -> String {
        let payload = format!("v0:{timestamp}:{}", String::from_utf8_lossy(body));
        format!(
            "v0={}",
            hmac::to_hex(&hmac::hmac_sha256(SECRET.as_bytes(), payload.as_bytes()))
        )
    }

    fn signed_request(body: serde_json::Value) -> WebhookRequest {
        let raw = serde_json::to_vec(&body).unwrap();
        // Timestamp tek kez hesaplanır: başlık ile imza aynı ts'yi kullanır
        // (saniye sınırı yarışında aynen doğrulanabilir olmalı).
        let timestamp = now_unix_ms() / 1000;
        WebhookRequest {
            method: "POST".into(),
            path: "/hooks/slack".into(),
            headers: vec![
                ("content-type".into(), "application/json".into()),
                ("x-slack-request-timestamp".into(), timestamp.to_string()),
                ("x-slack-signature".into(), signature(timestamp, &raw)),
            ],
            body: raw,
            query: None,
        }
    }

    #[tokio::test]
    async fn url_verification_challenge_is_reflected_after_signature_check() {
        let source = Arc::new(PushInboundSource::new("slack", 8));
        let receiver = SlackEventsWebhook::new(source, SECRET);
        let response = receiver
            .handle(signed_request(json!({
                "type": "url_verification",
                "challenge": "c5x7"
            })))
            .await
            .unwrap();
        assert_eq!(response.status, 200);
        assert!(response.body.contains("c5x7"));
    }

    #[tokio::test]
    async fn bad_signature_and_stale_timestamp_are_unauthorized() {
        let source = Arc::new(PushInboundSource::new("slack", 8));
        let receiver = SlackEventsWebhook::new(source, SECRET);

        // Bozuk imza.
        let mut bad = signed_request(json!({ "type": "url_verification", "challenge": "x" }));
        bad.headers.retain(|(name, _)| name != "x-slack-signature");
        bad.headers
            .push(("x-slack-signature".into(), "v0=00ff".into()));
        assert_eq!(receiver.handle(bad).await.unwrap().status, 401);

        // 6 dakika eski timestamp (replay penceresi dışı).
        let stale = WebhookRequest {
            method: "POST".into(),
            path: "/hooks/slack".into(),
            headers: vec![
                (
                    "x-slack-request-timestamp".into(),
                    (now_unix_ms() / 1000 - 360).to_string(),
                ),
                (
                    "x-slack-signature".into(),
                    signature(
                        now_unix_ms() / 1000 - 360,
                        br#"{"type":"url_verification"}"#,
                    ),
                ),
            ],
            body: br#"{"type":"url_verification"}"#.to_vec(),
            query: None,
        };
        assert_eq!(receiver.handle(stale).await.unwrap().status, 401);
    }

    #[tokio::test]
    async fn event_callback_normalizes_into_source_golden() {
        let source = Arc::new(PushInboundSource::new("slack", 8));
        let receiver = SlackEventsWebhook::new(Arc::clone(&source), SECRET);
        let response = receiver
            .handle(signed_request(json!({
                "type": "event_callback",
                "event": {
                    "type": "message",
                    "channel": "C123",
                    "user": "U42",
                    "text": "durum?",
                    "ts": "1700000001.000100"
                }
            })))
            .await
            .unwrap();
        assert_eq!(response.status, 200);

        let mut subscription = source.subscribe().unwrap();
        let incoming = tokio::time::timeout(std::time::Duration::from_secs(2), subscription.recv())
            .await
            .expect("mesaj arabelleğe yazılmalı")
            .unwrap();
        // Altın normalizasyon (tam eşleşme):
        let expected = crate::message::IncomingMessage::new("slack", "C123", "U42", "durum?")
            .with_id("1700000001.000100")
            .with_raw(serde_json::json!({
                "type": "event_callback",
                "event": {
                    "type": "message",
                    "channel": "C123",
                    "user": "U42",
                    "text": "durum?",
                    "ts": "1700000001.000100"
                }
            }));
        assert_eq!(incoming, expected);
    }

    #[tokio::test]
    async fn api_sender_posts_message_and_reads_ts_receipt() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(bearer_token("xoxb-test"))
            .and(body_partial_json(json!({
                "channel": "C123",
                "text": "merhaba",
                "thread_ts": "1700.1"
            })))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "ok": true, "ts": "1700000100.000200", "channel": "C123"
            })))
            .expect(1)
            .mount(&server)
            .await;

        let sender =
            SlackApiSender::with_base_url("xoxb-test", server.uri(), default_http_client());
        let outgoing = crate::message::OutgoingMessage {
            reply_to: Some("1700.1".into()),
            ..crate::message::OutgoingMessage::new("slack", "C123", "merhaba")
        };
        let receipt = sender.send(outgoing).await.unwrap();
        assert_eq!(receipt.message_id.as_deref(), Some("1700000100.000200"));
    }

    #[tokio::test]
    async fn api_sender_maps_ok_false_to_http_error() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "ok": false, "error": "channel_not_found"
            })))
            .mount(&server)
            .await;

        let sender =
            SlackApiSender::with_base_url("xoxb-test", server.uri(), default_http_client());
        let error = sender
            .send(crate::message::OutgoingMessage::new(
                "slack", "X", "merhaba",
            ))
            .await
            .unwrap_err();
        assert!(
            matches!(error, GatewayError::Http { message, .. } if message == "channel_not_found")
        );
    }

    #[tokio::test]
    async fn adapter_requires_secret_and_bot_token() {
        let error = SlackAdapter::new(SlackConfig {
            signing_secret: String::new(),
            bot_token: Some("xoxb".into()),
            api_base: None,
            capacity: None,
            per_minute: None,
        })
        .unwrap_err();
        assert!(matches!(error, GatewayError::Config(_)));

        let error = SlackAdapter::new(SlackConfig {
            signing_secret: SECRET.into(),
            bot_token: None,
            api_base: None,
            capacity: None,
            per_minute: None,
        })
        .unwrap_err();
        assert!(matches!(error, GatewayError::Config(_)));
    }

    #[tokio::test]
    async fn adapter_end_to_end_via_hub() {
        let adapter = SlackAdapter::new(SlackConfig {
            signing_secret: SECRET.into(),
            bot_token: Some("xoxb-test".into()),
            api_base: None,
            capacity: None,
            per_minute: None,
        })
        .unwrap();
        let hub = Arc::new(crate::platform::ChannelHub::new(
            crate::router::SessionScope::PerChat,
            Arc::new(crate::router::InMemorySessionStore::new()),
            Arc::new(DefaultIdentityResolver),
        ));
        hub.mount(Arc::new(adapter));

        let cancel = CancellationToken::new();
        let mut handles = crate::platform::spawn_inbound_pumps(Arc::clone(&hub), cancel.clone());
        let mut routed = hub.routed().unwrap();

        let response = hub
            .dispatch_webhook(signed_request(json!({
                "type": "event_callback",
                "event": {
                    "type": "message",
                    "channel": "C999",
                    "user": "U7",
                    "text": "hub'a düş",
                    "ts": "1700.5"
                }
            })))
            .await;
        assert_eq!(response.status, 200);

        let routed_msg = tokio::time::timeout(std::time::Duration::from_secs(2), routed.recv())
            .await
            .expect("events callback hub'a ulaşmalı")
            .unwrap();
        assert_eq!(routed_msg.message.text, "hub'a düş");
        assert_eq!(routed_msg.identity.canonical_user, "slack:U7");
        assert_eq!(
            routed_msg.identity.chat_kind,
            crate::identity::ChatKind::Group
        );

        cancel.cancel();
        for handle in handles.drain(..) {
            handle.await.unwrap();
        }
    }
}
