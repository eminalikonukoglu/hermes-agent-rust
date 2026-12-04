//! Slack incoming webhook göndericisi.
//!
//! Referans: base-hermes slack adapter'ının legacy webhook yolu. Incoming
//! webhook başarılı yanıtta düz metin `ok` döndürür (mesaj id yok); receipt
//! `message_id: None` ile gönderilir. Kanal override'ı bazı workspace
//! yapılandırmalarında yok sayılır — `channel` alanı yine de taşınır.

use async_trait::async_trait;
use serde_json::{Value, json};

use crate::error::GatewayError;
use crate::message::OutgoingMessage;
use crate::sender::{
    DeliveryReceipt, OutboundSender, default_http_client, error_from_response, retry_after_header,
};
use crate::util::now_unix_ms;

/// Slack incoming webhook göndericisi.
#[derive(Debug, Clone)]
pub struct SlackWebhookSender {
    http: reqwest::Client,
    webhook_url: String,
}

impl SlackWebhookSender {
    /// Varsayılan istemciyle gönderici.
    #[must_use]
    pub fn new(webhook_url: impl Into<String>) -> Self {
        Self::with_client(webhook_url, default_http_client())
    }

    /// İstemci de dışarıdan verilir.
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
impl OutboundSender for SlackWebhookSender {
    fn channel(&self) -> &str {
        "slack"
    }

    async fn send(&self, message: OutgoingMessage) -> Result<DeliveryReceipt, GatewayError> {
        let response = self
            .http
            .post(self.webhook_url.trim_end_matches('/'))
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
        // Incoming webhook başarı göstergesi: düz metin "ok".
        if text.trim() != "ok" {
            return Err(GatewayError::Http {
                status,
                message: text,
            });
        }

        Ok(DeliveryReceipt {
            message_id: None,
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
    fn body_contract_channel_text_thread() {
        let plain = SlackWebhookSender::build_body(&OutgoingMessage::new("slack", "C1", "selam"));
        assert_eq!(plain["channel"], json!("C1"));
        assert_eq!(plain["text"], json!("selam"));
        assert!(plain.get("thread_ts").is_none());

        let thread = OutgoingMessage {
            reply_to: Some("1700.1".to_owned()),
            ..OutgoingMessage::new("slack", "C1", "yanıt")
        };
        let body = SlackWebhookSender::build_body(&thread);
        assert_eq!(body["thread_ts"], json!("1700.1"));
    }
}
