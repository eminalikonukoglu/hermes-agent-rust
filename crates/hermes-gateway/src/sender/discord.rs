//! Discord webhook göndericisi.
//!
//! Webhook uç noktası (`https://discord.com/api/webhooks/<id>/<token>`)
//! bot token'ı yerine kullanılır; kimlik URL'de gizlenir. `wait=true`
//! parametresiyle Discord oluşturulan mesajı döndürür (receipt id).

use async_trait::async_trait;
use serde_json::{Value, json};

use crate::error::GatewayError;
use crate::message::OutgoingMessage;
use crate::sender::{
    DeliveryReceipt, OutboundSender, default_http_client, error_from_response, retry_after_header,
};
use crate::util::now_unix_ms;

/// Discord webhook göndericisi.
#[derive(Debug, Clone)]
pub struct DiscordWebhookSender {
    http: reqwest::Client,
    webhook_url: String,
}

impl DiscordWebhookSender {
    /// Varsayılan istemciyle gönderici.
    #[must_use]
    pub fn new(webhook_url: impl Into<String>) -> Self {
        Self::with_client(webhook_url, default_http_client())
    }

    /// İstemci de dışarıdan verilir (testler/paylaşılan havuz).
    #[must_use]
    pub fn with_client(webhook_url: impl Into<String>, http: reqwest::Client) -> Self {
        Self {
            http,
            webhook_url: webhook_url.into(),
        }
    }

    /// İstek gövdesi sözleşmesi (testlerin doğruladığı).
    pub(crate) fn build_body(message: &OutgoingMessage) -> Value {
        let mut body = json!({
            "content": message.text,
            // Varsayılan mention davranışı kapatılır: agent metni mention
            // karakterleri taşıyabilir; echo döngüsü riski önlenir.
            "allowed_mentions": { "parse": [] },
        });
        if let Some(reply) = &message.reply_to {
            // type 19 = REPLY referansı.
            body["message_reference"] = json!({ "type": 19, "message_id": reply });
        }
        body
    }
}

#[async_trait]
impl OutboundSender for DiscordWebhookSender {
    fn channel(&self) -> &str {
        "discord"
    }

    async fn send(&self, message: OutgoingMessage) -> Result<DeliveryReceipt, GatewayError> {
        let url = format!("{}?wait=true", self.webhook_url.trim_end_matches('/'));
        let response = self
            .http
            .post(&url)
            .json(&Self::build_body(&message))
            .send()
            .await
            .map_err(|err| GatewayError::Network(err.to_string()))?;

        let status = response.status().as_u16();
        let retry_after = retry_after_header(&response);
        let text = response
            .text()
            .await
            .map_err(|err| GatewayError::Network(err.to_string()))?;
        if !(200..300).contains(&status) {
            return Err(error_from_response(status, retry_after.as_deref(), text));
        }

        // wait=true: oluşturulan mesaj nesnesi döner.
        let message_id = serde_json::from_str::<Value>(&text)
            .ok()
            .and_then(|value| value.get("id").and_then(Value::as_str).map(str::to_owned));
        Ok(DeliveryReceipt {
            message_id,
            sent_at_ms: now_unix_ms(),
        })
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use serde_json::json;

    #[test]
    fn body_contract_content_allowed_mentions_and_reference() {
        let plain =
            DiscordWebhookSender::build_body(&OutgoingMessage::new("discord", "c", "merhaba"));
        assert_eq!(plain["content"], json!("merhaba"));
        assert_eq!(plain["allowed_mentions"]["parse"], json!([]));
        assert!(plain.get("message_reference").is_none());

        let reply = OutgoingMessage {
            reply_to: Some("1000".to_owned()),
            ..OutgoingMessage::new("discord", "c", "yanıt")
        };
        let body = DiscordWebhookSender::build_body(&reply);
        assert_eq!(
            body["message_reference"],
            json!({ "type": 19, "message_id": "1000" })
        );
    }
}
