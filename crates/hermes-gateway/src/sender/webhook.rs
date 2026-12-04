//! Genel JSON POST göndericisi + opsiyonel HMAC-SHA256 imza.
//!
//! PLAN §11 "Webhook" giden ucunun yalın hali: gövde ham JSON baytlarıdır;
//! secret verilmişse `X-Hermes-Signature: sha256=<hex>` başlığı
//! ([`crate::sender::hmac`]) gövde üzerinde hesaplanır — başlık ve URL imzaya
//! girmez, böylece alıcı taraf salt gövdeyle doğrulayabilir.

use async_trait::async_trait;
use serde_json::{Value, json};

use crate::error::GatewayError;
use crate::message::OutgoingMessage;
use crate::sender::hmac;
use crate::sender::{
    DeliveryReceipt, OutboundSender, default_http_client, error_from_response, retry_after_header,
};
use crate::util::now_unix_ms;

/// İmza başlığı adı.
pub const SIGNATURE_HEADER: &str = "X-Hermes-Signature";

/// Genel webhook göndericisi.
#[derive(Debug, Clone)]
pub struct GenericWebhookSender {
    http: reqwest::Client,
    url: String,
    /// İmza anahtarı; `None` ise imza başlığı yazılmaz.
    secret: Option<Vec<u8>>,
    extra_headers: Vec<(String, String)>,
}

impl GenericWebhookSender {
    /// Secret'sız gönderici (imza yok).
    #[must_use]
    pub fn new(url: impl Into<String>) -> Self {
        Self::with_secret(url, None)
    }

    /// Secret'lı gönderici: `secret` baytları HMAC-SHA256 anahtarıdır.
    #[must_use]
    pub fn with_secret(url: impl Into<String>, secret: Option<Vec<u8>>) -> Self {
        Self::with_client_and_secret(url, secret, default_http_client())
    }

    /// İstemci de dışarıdan verilir.
    #[must_use]
    pub fn with_client_and_secret(
        url: impl Into<String>,
        secret: Option<Vec<u8>>,
        http: reqwest::Client,
    ) -> Self {
        Self {
            http,
            url: url.into(),
            secret,
            extra_headers: Vec::new(),
        }
    }

    /// Sabit başlık ekler (her istekte yazılır; tekrar eklemek üzerine yazar).
    #[must_use]
    pub fn with_extra_header(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.extra_headers.push((name.into(), value.into()));
        self
    }

    /// Giden zarfın JSON hali (testlerin ve imzanın doğruladığı gövde).
    #[must_use]
    pub fn build_body(message: &OutgoingMessage) -> Value {
        json!({
            "channel": message.channel,
            "chat_id": message.chat_id,
            "text": message.text,
            "reply_to": message.reply_to,
            "attachments": message.attachments,
        })
    }
}

#[async_trait]
impl OutboundSender for GenericWebhookSender {
    fn channel(&self) -> &str {
        "webhook"
    }

    async fn send(&self, message: OutgoingMessage) -> Result<DeliveryReceipt, GatewayError> {
        let body = serde_json::to_vec(&Self::build_body(&message))?;
        let mut request = self
            .http
            .post(self.url.trim_end_matches('/'))
            .header(reqwest::header::CONTENT_TYPE, "application/json");

        if let Some(secret) = &self.secret {
            let signature = hmac::hmac_sha256(secret, &body);
            request = request.header(
                SIGNATURE_HEADER,
                format!("sha256={}", hmac::to_hex(&signature)),
            );
        }
        for (name, value) in &self.extra_headers {
            request = request.header(name.as_str(), value.as_str());
        }

        let response = request
            .body(body)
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

        // Alıcı JSON dönerse `{"message_id": ...}` receipt id olarak okunur;
        // aksi halde makbuzsuz başarı.
        let message_id = serde_json::from_str::<Value>(&text).ok().and_then(|value| {
            value
                .get("message_id")
                .and_then(Value::as_str)
                .map(str::to_owned)
        });
        Ok(DeliveryReceipt {
            message_id,
            sent_at_ms: now_unix_ms(),
        })
    }
}
