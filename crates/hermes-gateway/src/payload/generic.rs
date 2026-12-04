//! Genel webhook zarfı → [`IncomingMessage`].
//!
//! PLAN §11 kanal listesindeki "Webhook" girişinin en yalın hali: zarf
//! doğrudan [`IncomingMessage`] alan adlarını taşır (self-describing);
//! bilinen platform şeması olmayan/integrasyon yaratan herkes bu zarfı
//! kullanır.

use serde_json::Value;

use crate::error::GatewayError;
use crate::message::IncomingMessage;

/// Genel zarfı normalize eder.
///
/// Beklenen şema:
///
/// ```json
/// {
///   "channel": "ornek-kanal",
///   "chat_id": "c1",
///   "user_id": "u1",
///   "text": "merhaba",
///   "id": "m1",
///   "reply_to": "m0",
///   "attachments": [ { "media_type": "image/png", "payload": { "kind": "url", "url": "..." } } ]
/// }
/// ```
///
/// `channel` alanı boş/eksikse `"webhook"` varsayılır.
///
/// # Hatalar
/// `chat_id` veya `user_id` eksikse [`GatewayError::Serde`] (router anahtarı
/// bunlara muhtaçtır).
pub fn parse(payload: &Value) -> Result<Option<IncomingMessage>, GatewayError> {
    let Some(chat_id) = payload.get("chat_id").and_then(Value::as_str) else {
        return Err(GatewayError::Serde(serde::de::Error::custom(
            "genel zarf chat_id eksik",
        )));
    };
    let Some(user_id) = payload.get("user_id").and_then(Value::as_str) else {
        return Err(GatewayError::Serde(serde::de::Error::custom(
            "genel zarf user_id eksik",
        )));
    };

    let channel = payload
        .get("channel")
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
        .unwrap_or("webhook");

    let text = payload
        .get("text")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();

    let mut incoming =
        IncomingMessage::new(channel, chat_id, user_id, text).with_raw(payload.clone());
    if let Some(id) = payload.get("id").and_then(Value::as_str) {
        incoming = incoming.with_id(id.to_owned());
    }
    if let Some(reply) = payload.get("reply_to").and_then(Value::as_str) {
        incoming = incoming.with_reply_to(reply.to_owned());
    }
    if let Ok(attachments) = serde_json::from_value::<Vec<crate::message::Attachment>>(
        payload.get("attachments").cloned().unwrap_or_default(),
    ) {
        incoming.attachments = attachments;
    }

    Ok(Some(incoming))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use serde_json::json;

    #[test]
    fn parses_full_envelope() {
        let payload = json!({
            "channel": "ornek",
            "chat_id": "c1",
            "user_id": "u1",
            "text": "merhaba",
            "id": "m1",
            "reply_to": "m0",
            "attachments": [{ "media_type": "image/png", "payload": { "kind": "url", "url": "https://x/f.png" } }]
        });
        let incoming = parse(&payload).unwrap().unwrap();
        assert_eq!(incoming.channel, "ornek");
        assert_eq!(incoming.chat_id, "c1");
        assert_eq!(incoming.reply_to.as_deref(), Some("m0"));
        assert_eq!(incoming.attachments.len(), 1);
        assert_eq!(incoming.raw, payload);
    }

    #[test]
    fn defaults_channel_to_webhook() {
        let payload = json!({ "chat_id": "c", "user_id": "u", "text": "" });
        let incoming = parse(&payload).unwrap().unwrap();
        assert_eq!(incoming.channel, "webhook");
        assert!(incoming.attachments.is_empty());
    }

    #[test]
    fn missing_user_id_is_error() {
        let payload = json!({ "chat_id": "c" });
        assert!(parse(&payload).is_err());
    }
}
