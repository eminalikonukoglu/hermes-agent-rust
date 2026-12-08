//! WhatsApp Cloud API platform adapter'ı (feature `whatsapp`).
//!
//! Referans: base-hermes `plugins/platforms/whatsapp_cloud` davranışı —
//! Meta subscription handshake (GET `hub.*`), `X-Hub-Signature-256` HMAC
//! doğrulaması ve Graph API `/{phone_number_id}/messages` gönderimi. SDK
//! yok: istemci elle `reqwest` + serde ile yazılır.
//!
//! Güvenlik duruşu (base-hermes paraleli, **fail-closed**):
//! * `verify_token` yapılandırılmamışsa GET handshake 503 ile reddedilir —
//!   "her token'ı kabul et" yolu yoktur (saldırgan aboneliği devralamaz).
//! * `app_secret` yapılandırılmamışsa POST doğrulamasız kabul edilmez.
//! * POST başarılı işlendikten sonra her koşulda 200 döner (Meta non-2xx'i
//!   7 gün boyunca yeniden dener; mükerrer iş yükü oluşur).

use std::sync::Arc;

use async_trait::async_trait;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use crate::adapter::{InboundSource, PushInboundSource};
use crate::error::GatewayError;
use crate::inbound::{WebhookReceiver, WebhookRequest, WebhookResponse};
use crate::platform::{PlatformAdapter, default_bucket};
use crate::rate_limit::TokenBucket;
use crate::reliable::ReliableOutboundSender;
use crate::sender::hmac;
use crate::sender::{DeliveryReceipt, OutboundSender, default_http_client};
use crate::util::now_unix_ms;

/// Graph API kökü.
const DEFAULT_GRAPH_BASE: &str = "https://graph.facebook.com";
/// Varsayılan Graph API sürümü.
const DEFAULT_API_VERSION: &str = "v21.0";

/// WhatsApp Cloud API yapılandırması.
#[derive(Debug, Clone, Deserialize)]
pub struct WhatsAppConfig {
    /// Telefon numarası kimliği (gönderim hedefinin sahibi).
    pub phone_number_id: String,
    /// Kalıcı erişim jetonu (gönderim için).
    pub access_token: String,
    /// Hub doğrulama jetonu (GET handshake; `None` → handshake reddedilir).
    #[serde(default)]
    pub verify_token: Option<String>,
    /// App secret (`X-Hub-Signature-256` doğrulaması; `None` → POST reddedilir).
    #[serde(default)]
    pub app_secret: Option<String>,
    /// Graph API sürümü (varsayılan `v21.0`).
    #[serde(default)]
    pub api_version: Option<String>,
    /// Rate limit bucket kapasitesi (varsayılan: platform tablosu).
    #[serde(default)]
    pub capacity: Option<u32>,
    /// Rate limit ortalama hızı — dakikada mesaj (varsayılan: platform tablosu).
    #[serde(default)]
    pub per_minute: Option<f64>,
}

/// WhatsApp webhook alıcısı (`/hooks/whatsapp`): GET handshake + POST gövde.
pub struct WhatsAppWebhook {
    source: Arc<PushInboundSource>,
    verify_token: Option<String>,
    app_secret: Option<Vec<u8>>,
}

impl std::fmt::Debug for WhatsAppWebhook {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WhatsAppWebhook")
            .field("verify_token_configured", &self.verify_token.is_some())
            .field("app_secret_configured", &self.app_secret.is_some())
            .finish()
    }
}

impl WhatsAppWebhook {
    /// Yeni alıcı; iki secret de opsiyonel ama eksikleri fail-closed reddedilir.
    #[must_use]
    pub fn new(
        source: Arc<PushInboundSource>,
        verify_token: Option<String>,
        app_secret: Option<String>,
    ) -> Self {
        Self {
            source,
            verify_token,
            app_secret: app_secret.map(String::into_bytes),
        }
    }

    /// Meta subscription handshake: `hub.mode=subscribe` + `hub.verify_token`
    /// eşleşirse `hub.challenge` düz metin yansıtılır (sabit-zaman eşleşme).
    fn handle_verification(&self, request: &WebhookRequest) -> Option<WebhookResponse> {
        if request.method != "GET" {
            return None;
        }
        let Some(expected) = &self.verify_token else {
            // Yapılandırılmamışsa reddet: "her token'ı kabul et" saldırı
            // yüzeyi olur (base-hermes paraleli).
            return Some(WebhookResponse::server_error(
                "verify_token yapılandırılmamış",
            ));
        };
        if request.query_param("hub.mode").as_deref() != Some("subscribe") {
            return Some(WebhookResponse {
                status: 400,
                content_type: "text/plain; charset=utf-8".into(),
                body: "bad mode".into(),
            });
        }
        let Some(provided) = request.query_param("hub.verify_token") else {
            return Some(WebhookResponse::unauthorized());
        };
        if !hmac::verify_constant_time(expected.as_bytes(), provided.as_bytes()) {
            return Some(WebhookResponse {
                status: 403,
                content_type: "text/plain; charset=utf-8".into(),
                body: "verify_token mismatch".into(),
            });
        }
        match request.query_param("hub.challenge") {
            Some(challenge) if !challenge.is_empty() => Some(WebhookResponse::text(challenge)),
            _ => Some(WebhookResponse {
                status: 400,
                content_type: "text/plain; charset=utf-8".into(),
                body: "missing challenge".into(),
            }),
        }
    }
}

#[async_trait]
impl WebhookReceiver for WhatsAppWebhook {
    fn route(&self) -> &str {
        "/hooks/whatsapp"
    }

    async fn handle(&self, request: WebhookRequest) -> Result<WebhookResponse, GatewayError> {
        if let Some(response) = self.handle_verification(&request) {
            return Ok(response);
        }

        // İmza: ham gövde üzerinden `X-Hub-Signature-256: sha256=<hex>`.
        let Some(secret) = &self.app_secret else {
            return Ok(WebhookResponse::server_error(
                "app_secret yapılandırılmamış",
            ));
        };
        let Some(signature) = request.header("x-hub-signature-256") else {
            return Ok(WebhookResponse::unauthorized());
        };
        if !hmac::verify_hex_signature(secret, &request.body, signature) {
            return Ok(WebhookResponse::unauthorized());
        }

        let payload = match crate::inbound::parse_json_body(&request) {
            Ok(value) => value,
            Err(response) => return Ok(response),
        };
        match crate::payload::whatsapp::parse(&payload) {
            Ok(Some(message)) => self
                .source
                .sender()
                .send(message)
                .await
                .map(|_| WebhookResponse::ok(r#"{"accepted":true}"#))
                .map_err(|_| GatewayError::Other("whatsapp arabelleği kapandı".into())),
            Ok(None) => Ok(WebhookResponse::ok(
                r#"{"accepted":false,"reason":"non-message payload"}"#,
            )),
            Err(error) => Ok(WebhookResponse::server_error(error)),
        }
    }
}

/// WhatsApp Cloud API `messages` göndericisi (Graph API).
#[derive(Debug, Clone)]
pub struct WhatsAppCloudSender {
    http: reqwest::Client,
    graph_base: String,
    api_version: String,
    phone_number_id: String,
    access_token: String,
}

impl WhatsAppCloudSender {
    /// Varsayılan Graph kökü + sürümü ile gönderici.
    #[must_use]
    pub fn new(phone_number_id: impl Into<String>, access_token: impl Into<String>) -> Self {
        Self::with_endpoint(
            phone_number_id,
            access_token,
            DEFAULT_GRAPH_BASE,
            DEFAULT_API_VERSION,
            default_http_client(),
        )
    }

    /// Uç nokta + istemci dışarıdan verilir (testler: wiremock).
    #[must_use]
    pub fn with_endpoint(
        phone_number_id: impl Into<String>,
        access_token: impl Into<String>,
        graph_base: impl Into<String>,
        api_version: impl Into<String>,
        http: reqwest::Client,
    ) -> Self {
        Self {
            http,
            graph_base: graph_base.into().trim_end_matches('/').to_owned(),
            api_version: api_version.into(),
            phone_number_id: phone_number_id.into(),
            access_token: access_token.into(),
        }
    }

    /// İstek gövdesi sözleşmesi (testlerin doğruladığı): `text` mesajı +
    /// opsiyonel `context` (yanıt) + `messaging_product`.
    #[must_use]
    pub fn build_body(message: &crate::message::OutgoingMessage) -> Value {
        let mut body = json!({
            "messaging_product": "whatsapp",
            "to": message.chat_id,
            "type": "text",
            "text": { "body": message.text },
        });
        if let Some(reply) = &message.reply_to {
            body["context"] = json!({ "message_id": reply });
        }
        body
    }
}

#[async_trait]
impl OutboundSender for WhatsAppCloudSender {
    fn channel(&self) -> &str {
        "whatsapp"
    }

    async fn send(
        &self,
        message: crate::message::OutgoingMessage,
    ) -> Result<DeliveryReceipt, GatewayError> {
        let url = format!(
            "{}/{}/{}/messages",
            self.graph_base, self.api_version, self.phone_number_id
        );
        let response = self
            .http
            .post(&url)
            .bearer_auth(&self.access_token)
            .json(&Self::build_body(&message))
            .send()
            .await
            .map_err(|err| GatewayError::Network(err.to_string()))?;

        let status = response.status().as_u16();
        let retry_after = response
            .headers()
            .get(reqwest::header::RETRY_AFTER)
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned);
        let body = response
            .text()
            .await
            .map_err(|err| GatewayError::Network(err.to_string()))?;
        if status == 429 {
            let retry_after_ms = retry_after
                .and_then(|value| value.trim().parse::<u64>().ok())
                .unwrap_or(1)
                .saturating_mul(1_000);
            return Err(GatewayError::RateLimited { retry_after_ms });
        }
        if !(200..300).contains(&status) {
            return Err(crate::sender::error_from_response(
                status,
                retry_after.as_deref(),
                body,
            ));
        }
        let payload: Value = serde_json::from_str(&body)?;
        Ok(DeliveryReceipt {
            message_id: payload
                .pointer("/messages/0/id")
                .and_then(Value::as_str)
                .map(str::to_owned),
            sent_at_ms: now_unix_ms(),
        })
    }
}

/// WhatsApp adapter: hub doğrulama + imzalı webhook + Graph gönderici.
pub struct WhatsAppAdapter {
    source: Arc<PushInboundSource>,
    webhook: WhatsAppWebhook,
    sender: Arc<ReliableOutboundSender>,
}

impl std::fmt::Debug for WhatsAppAdapter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WhatsAppAdapter")
            .field("channel", &"whatsapp")
            .finish()
    }
}

impl WhatsAppAdapter {
    /// Yapılandırmadan kurar.
    ///
    /// # Hatalar
    /// [`GatewayError::Config`] — phone_number_id/access_token boş.
    pub fn new(config: WhatsAppConfig) -> Result<Self, GatewayError> {
        Self::with_parts(config, default_http_client())
    }

    /// HTTP istemcisi dışarıdan verilir (testler: wiremock).
    ///
    /// # Hatalar
    /// [`GatewayError::Config`] — phone_number_id/access_token boş.
    pub fn with_parts(config: WhatsAppConfig, http: reqwest::Client) -> Result<Self, GatewayError> {
        if config.phone_number_id.trim().is_empty() {
            return Err(GatewayError::Config("phone_number_id boş".into()));
        }
        if config.access_token.trim().is_empty() {
            return Err(GatewayError::Config("access_token boş".into()));
        }
        let source = Arc::new(PushInboundSource::new("whatsapp", 64));
        let webhook = WhatsAppWebhook::new(
            Arc::clone(&source),
            config.verify_token.clone(),
            config.app_secret.clone(),
        );
        let graph_base = DEFAULT_GRAPH_BASE;
        let api_version = config
            .api_version
            .clone()
            .unwrap_or_else(|| DEFAULT_API_VERSION.into());
        let default = default_bucket("whatsapp");
        let sender = Arc::new(ReliableOutboundSender::new(
            Arc::new(WhatsAppCloudSender::with_endpoint(
                config.phone_number_id,
                config.access_token,
                graph_base,
                api_version,
                http,
            )),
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
impl PlatformAdapter for WhatsAppAdapter {
    fn channel(&self) -> &str {
        "whatsapp"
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

    // Push-yalnız platform: run_inbound varsayılan (anında döner).
    async fn run_inbound(&self, _cancel: CancellationToken) -> Result<(), GatewayError> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use serde_json::json;
    use wiremock::matchers::{bearer_token, body_partial_json, method};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    const VERIFY_TOKEN: &str = "hub-secret";
    const APP_SECRET: &str = "app-secret";

    fn config() -> WhatsAppConfig {
        WhatsAppConfig {
            phone_number_id: "PN1".into(),
            access_token: "EAAG-test".into(),
            verify_token: Some(VERIFY_TOKEN.into()),
            app_secret: Some(APP_SECRET.into()),
            api_version: None,
            capacity: None,
            per_minute: None,
        }
    }

    fn signed_post(body: &Value) -> WebhookRequest {
        let raw = serde_json::to_vec(body).unwrap();
        WebhookRequest {
            method: "POST".into(),
            path: "/hooks/whatsapp".into(),
            headers: vec![(
                "x-hub-signature-256".into(),
                format!(
                    "sha256={}",
                    hmac::to_hex(&hmac::hmac_sha256(APP_SECRET.as_bytes(), &raw))
                ),
            )],
            body: raw,
            query: None,
        }
    }

    #[tokio::test]
    async fn hub_verification_echoes_challenge_on_match() {
        let adapter = WhatsAppAdapter::new(config()).unwrap();
        let webhook = &adapter.webhook;

        let request = WebhookRequest {
            method: "GET".into(),
            path: "/hooks/whatsapp".into(),
            headers: vec![],
            body: Vec::new(),
            query: Some(
                "hub.mode=subscribe&hub.verify_token=hub-secret&hub.challenge=CH%21LL+ENGE".into(),
            ),
        };
        let response = webhook.handle(request).await.unwrap();
        assert_eq!(response.status, 200);
        assert_eq!(response.content_type, "text/plain; charset=utf-8");
        assert_eq!(response.body, "CH!LL ENGE");
    }

    #[tokio::test]
    async fn hub_verification_fails_closed_on_mismatch_and_missing_config() {
        let adapter = WhatsAppAdapter::new(config()).unwrap();
        let wrong = WebhookRequest {
            method: "GET".into(),
            path: "/hooks/whatsapp".into(),
            headers: vec![],
            body: Vec::new(),
            query: Some("hub.mode=subscribe&hub.verify_token=yanlış&hub.challenge=x".into()),
        };
        assert_eq!(adapter.webhook.handle(wrong).await.unwrap().status, 403);

        // verify_token yapılandırılmamışsa handshake reddedilir (fail-closed).
        let source = Arc::new(PushInboundSource::new("whatsapp", 8));
        let open = WhatsAppWebhook::new(source, None, None);
        let probe = WebhookRequest {
            method: "GET".into(),
            path: "/hooks/whatsapp".into(),
            headers: vec![],
            body: Vec::new(),
            query: Some("hub.mode=subscribe&hub.verify_token=herhangibir&hub.challenge=x".into()),
        };
        assert_eq!(open.handle(probe).await.unwrap().status, 500);
    }

    #[tokio::test]
    async fn post_requires_valid_hub_signature_and_normalizes_golden() {
        let adapter = WhatsAppAdapter::new(config()).unwrap();

        // İmzasız → 401.
        let mut unsigned = signed_post(&json!({}));
        unsigned.headers.clear();
        assert_eq!(adapter.webhook.handle(unsigned).await.unwrap().status, 401);

        // İmzalı → normalize + arabellek; altın normalizasyon.
        let payload = json!({
            "object": "whatsapp_business_account",
            "entry": [{
                "id": "WABA1",
                "changes": [{
                    "field": "messages",
                    "value": {
                        "contacts": [{ "profile": { "name": "Ali" }, "wa_id": "905551112233" }],
                        "messages": [{
                            "from": "905551112233",
                            "id": "wamid.GOLDEN",
                            "timestamp": "1700000000",
                            "type": "text",
                            "text": { "body": "siparişim nerede?" }
                        }]
                    }
                }]
            }]
        });
        let response = adapter.webhook.handle(signed_post(&payload)).await.unwrap();
        assert_eq!(response.status, 200);

        let mut subscription = adapter.source().unwrap().subscribe().unwrap();
        let incoming = tokio::time::timeout(std::time::Duration::from_secs(2), subscription.recv())
            .await
            .expect("mesaj arabelleğe yazılmalı")
            .unwrap();
        let expected = crate::message::IncomingMessage::new(
            "whatsapp",
            "905551112233",
            "905551112233",
            "siparişim nerede?",
        )
        .with_id("wamid.GOLDEN")
        .with_raw({
            let mut raw = payload.clone();
            raw["display_name"] = json!("Ali");
            raw
        });
        assert_eq!(incoming, expected);
    }

    #[tokio::test]
    async fn cloud_sender_posts_message_and_reads_wamid() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(bearer_token("EAAG-test"))
            .and(body_partial_json(json!({
                "messaging_product": "whatsapp",
                "to": "905551112233",
                "type": "text",
                "text": { "body": "kargonuz yolda" }
            })))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "messaging_product": "whatsapp",
                "messages": [{ "id": "wamid.OUT1" }]
            })))
            .expect(1)
            .mount(&server)
            .await;

        let sender = WhatsAppCloudSender::with_endpoint(
            "PN1",
            "EAAG-test",
            server.uri(),
            "v21.0",
            default_http_client(),
        );
        let receipt = sender
            .send(crate::message::OutgoingMessage::new(
                "whatsapp",
                "905551112233",
                "kargonuz yolda",
            ))
            .await
            .unwrap();
        assert_eq!(receipt.message_id.as_deref(), Some("wamid.OUT1"));
    }

    #[tokio::test]
    async fn cloud_sender_reply_carries_context_message_id() {
        let reply = crate::message::OutgoingMessage {
            reply_to: Some("wamid.ORIG".into()),
            ..crate::message::OutgoingMessage::new("whatsapp", "90555", "yanıt")
        };
        let body = WhatsAppCloudSender::build_body(&reply);
        assert_eq!(body["context"]["message_id"], json!("wamid.ORIG"));
        assert_eq!(body["messaging_product"], json!("whatsapp"));
    }

    #[tokio::test]
    async fn adapter_requires_ids() {
        let mut cfg = config();
        cfg.phone_number_id = String::new();
        assert!(matches!(
            WhatsAppAdapter::new(cfg).unwrap_err(),
            GatewayError::Config(_)
        ));
    }
}
