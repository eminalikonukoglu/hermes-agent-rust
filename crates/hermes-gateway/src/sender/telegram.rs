//! Telegram Bot API `sendMessage` göndericisi.
//!
//! Bot token yalnızca env/config'den gelir (çağıranın sorumluluğu); token
//! URL yolunda taşınır — Telegram API'nin tek kimlik doğrulama biçimi.
//! Testler token'lı sahte uçla (`wiremock`) doğrular.

use async_trait::async_trait;
use serde_json::{Value, json};

use crate::error::GatewayError;
use crate::message::OutgoingMessage;
use crate::sender::{
    DeliveryReceipt, OutboundSender, default_http_client, error_from_response, retry_after_header,
};
use crate::util::now_unix_ms;

/// Varsayılan Bot API kökü.
const DEFAULT_BASE_URL: &str = "https://api.telegram.org";

/// Telegram Bot API `sendMessage` göndericisi.
#[derive(Debug, Clone)]
pub struct TelegramSender {
    http: reqwest::Client,
    base_url: String,
    bot_token: String,
}

impl TelegramSender {
    /// Yeni gönderici: varsayılan API kökü + [`default_http_client`].
    #[must_use]
    pub fn new(bot_token: impl Into<String>) -> Self {
        Self::with_base_url_and_client(bot_token, DEFAULT_BASE_URL, default_http_client())
    }

    /// Sahte/özel API kökü ile (testler, self-hosted api gateway).
    #[must_use]
    pub fn with_base_url(bot_token: impl Into<String>, base_url: impl Into<String>) -> Self {
        Self::with_base_url_and_client(bot_token, base_url, default_http_client())
    }

    /// İstemci de dışarıdan verilir (paylaşılan bağlantı havuzu).
    #[must_use]
    pub fn with_base_url_and_client(
        bot_token: impl Into<String>,
        base_url: impl Into<String>,
        http: reqwest::Client,
    ) -> Self {
        Self {
            http,
            base_url: base_url.into().trim_end_matches('/').to_owned(),
            bot_token: bot_token.into(),
        }
    }

    /// `sendMessage` gövdesini kurar (testlerin doğruladığı sözleşme).
    pub(crate) fn build_body(message: &OutgoingMessage) -> Value {
        let mut body = json!({
            "chat_id": message.chat_id,
            "text": message.text,
        });
        // reply_to_message_id sayısal bir alandır; sayıya çevrilemeyen
        // thread hedefi sessizce bırakılır (API reddi yerine zarif düşüş).
        if let Some(reply) = message
            .reply_to
            .as_deref()
            .and_then(|v| v.parse::<i64>().ok())
        {
            body["reply_to_message_id"] = json!(reply);
        }
        body
    }
}

#[async_trait]
impl OutboundSender for TelegramSender {
    fn channel(&self) -> &str {
        "telegram"
    }

    async fn send(&self, message: OutgoingMessage) -> Result<DeliveryReceipt, GatewayError> {
        let url = format!("{}/bot{}/sendMessage", self.base_url, self.bot_token);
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
        if status != 200 {
            return Err(error_from_response(status, retry_after.as_deref(), text));
        }

        let value: Value = serde_json::from_str(&text)?;
        let message_id = value
            .pointer("/result/message_id")
            .and_then(Value::as_i64)
            .map(|id| id.to_string());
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
    fn body_contract_chat_id_text_and_reply() {
        let with_reply = OutgoingMessage {
            reply_to: Some("77".to_owned()),
            ..OutgoingMessage::new("telegram", "42", "selam")
        };
        let body = TelegramSender::build_body(&with_reply);
        assert_eq!(body["chat_id"], json!("42"));
        assert_eq!(body["text"], json!("selam"));
        assert_eq!(body["reply_to_message_id"], json!(77));

        let plain = TelegramSender::build_body(&OutgoingMessage::new("telegram", "42", "selam"));
        assert!(plain.get("reply_to_message_id").is_none());
    }
}
