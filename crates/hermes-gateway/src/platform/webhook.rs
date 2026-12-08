//! Genel webhook kanalı (PLAN §11 "Webhook" girişi; çekirdek, feature'sız).
//!
//! phase2'de mevcut olan parçaların ([`crate::inbound::GenericWebhook`]
//! alıcısı + [`crate::sender::webhook::GenericWebhookSender`] göndericisi)
//! adapter yüzeyine bağlanmış hali: hem giden ucunda rate limit + retry
//! ([`ReliableOutboundSender`]) devrede, hem de [`PlatformAdapter`] olarak
//! hub'a monte edilebilir.
//!
//! Kimlik doğrulama: HMAC-SHA256 `X-Hermes-Signature: sha256=<hex>`
//! ([`crate::sender::hmac`]) — hem gelen hem giden taraf aynı secret
//! sözleşmesiyle çalışır.

use std::sync::Arc;

use async_trait::async_trait;
use tokio_util::sync::CancellationToken;

use crate::adapter::{InboundSource, PushInboundSource};
use crate::error::GatewayError;
use crate::inbound::WebhookReceiver;
use crate::platform::{PlatformAdapter, default_bucket};
use crate::reliable::ReliableOutboundSender;
use crate::sender::webhook::GenericWebhookSender;
use crate::sender::{OutboundSender, default_http_client};

/// Genel webhook adapter yapılandırması.
#[derive(Debug, Clone, serde::Deserialize)]
pub struct WebhookChannelConfig {
    /// HMAC secret (gelen doğrulama + giden imza; ZORUNLU — imzasız webhook
    /// kabulu spamdır ve kurulmaz).
    pub secret: String,
    /// Giden hedef URL (ZORUNLU).
    pub target_url: String,
    /// Rate limit bucket kapasitesi (varsayılan: platform tablosu).
    #[serde(default)]
    pub capacity: Option<u32>,
    /// Rate limit ortalama hızı — dakikada mesaj (varsayılan: platform tablosu).
    #[serde(default)]
    pub per_minute: Option<f64>,
}

/// Genel webhook adapter'ı (`/hooks/webhook` ↔ imzalı JSON POST).
pub struct WebhookChannel {
    source: Arc<PushInboundSource>,
    webhook: crate::inbound::GenericWebhook,
    sender: Arc<ReliableOutboundSender>,
}

impl std::fmt::Debug for WebhookChannel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WebhookChannel")
            .field("channel", &"webhook")
            .finish()
    }
}

impl WebhookChannel {
    /// Secret + hedef URL ile kurar.
    ///
    /// # Hatalar
    /// [`GatewayError::Config`] — secret veya URL boş.
    pub fn new(config: WebhookChannelConfig) -> Result<Self, GatewayError> {
        Self::with_parts(config, default_http_client())
    }

    /// HTTP istemcisi dışarıdan verilir (testler: wiremock).
    ///
    /// # Hatalar
    /// [`GatewayError::Config`] — secret veya URL boş.
    pub fn with_parts(
        config: WebhookChannelConfig,
        http: reqwest::Client,
    ) -> Result<Self, GatewayError> {
        if config.secret.trim().is_empty() {
            return Err(GatewayError::Config("secret boş".into()));
        }
        if config.target_url.trim().is_empty() {
            return Err(GatewayError::Config("target_url boş".into()));
        }
        let source = Arc::new(PushInboundSource::new("webhook", 64));
        let webhook = crate::inbound::GenericWebhook::new(
            Arc::clone(&source),
            config.secret.as_bytes().to_vec(),
        );
        let transport = GenericWebhookSender::with_client_and_secret(
            config.target_url,
            Some(config.secret.as_bytes().to_vec()),
            http,
        );
        let default = default_bucket("webhook");
        let sender = Arc::new(ReliableOutboundSender::new(
            Arc::new(transport),
            crate::rate_limit::TokenBucket::new(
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
impl PlatformAdapter for WebhookChannel {
    fn channel(&self) -> &str {
        "webhook"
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

    // Push-yalnız platform: fetch döngüsü yok.
    async fn run_inbound(&self, _cancel: CancellationToken) -> Result<(), GatewayError> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use serde_json::json;
    use std::time::Duration;
    use wiremock::matchers::{header, method};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    const SECRET: &str = "webhook-sirri";

    fn config(url: String) -> WebhookChannelConfig {
        WebhookChannelConfig {
            secret: SECRET.into(),
            target_url: url,
            capacity: None,
            per_minute: None,
        }
    }

    #[tokio::test]
    async fn adapter_routes_webhook_in_and_signs_out() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(header("content-type", "application/json"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "message_id": "srv-77"
            })))
            .expect(1)
            .mount(&server)
            .await;

        let adapter = WebhookChannel::new(config(server.uri())).unwrap();
        assert_eq!(adapter.channel(), "webhook");

        // Gelen: doğru imza ile genel zarf → arabellek.
        let envelope = json!({
            "chat_id": "c1",
            "user_id": "u1",
            "text": "genel webhook"
        });
        let raw = serde_json::to_vec(&envelope).unwrap();
        let signature =
            crate::sender::hmac::to_hex(&crate::sender::hmac::hmac_sha256(SECRET.as_bytes(), &raw));
        let response = adapter
            .webhook
            .handle(crate::inbound::WebhookRequest {
                method: "POST".into(),
                path: "/hooks/webhook".into(),
                headers: vec![(
                    crate::sender::webhook::SIGNATURE_HEADER.into(),
                    format!("sha256={signature}"),
                )],
                body: raw,
                query: None,
            })
            .await
            .unwrap();
        assert_eq!(response.status, 200);

        let mut subscription = adapter.source().unwrap().subscribe().unwrap();
        let incoming = tokio::time::timeout(Duration::from_secs(2), subscription.recv())
            .await
            .expect("zarf arabelleğe yazılmalı")
            .unwrap();
        assert_eq!(incoming.text, "genel webhook");

        // Giden: imzalı JSON POST; makbuz hedeften gelir.
        let receipt = adapter
            .sender()
            .send(crate::message::OutgoingMessage::new(
                "webhook",
                "c1",
                "giden yanıt",
            ))
            .await
            .unwrap();
        assert_eq!(receipt.message_id.as_deref(), Some("srv-77"));
    }

    #[tokio::test]
    async fn adapter_requires_secret_and_url() {
        let mut cfg = config("https://example.test/hook".into());
        cfg.secret = String::new();
        assert!(matches!(
            WebhookChannel::new(cfg).unwrap_err(),
            GatewayError::Config(_)
        ));

        let cfg = config(String::new());
        assert!(matches!(
            WebhookChannel::new(cfg).unwrap_err(),
            GatewayError::Config(_)
        ));
    }
}
