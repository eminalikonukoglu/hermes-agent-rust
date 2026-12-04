//! WhatsApp Cloud API webhook payload'ı → [`IncomingMessage`].
//!
//! Referans: Meta Cloud API `entry[].changes[].value.messages[]` şeması;
//! WhatsApp doğrudan (DM) olduğundan `chat_id = kullanıcı numarası`.
//! `statuses` (teslim bildirimi) mesajları `Ok(None)` döner.

use serde_json::Value;

use crate::error::GatewayError;
use crate::message::{Attachment, IncomingMessage};

/// WhatsApp Cloud API webhook gövdesini normalize eder.
///
/// # Hatalar
/// `entry` dizisi bozuksa [`GatewayError::Serde`].
pub fn parse(payload: &Value) -> Result<Option<IncomingMessage>, GatewayError> {
    let Some(message) = payload
        .pointer("/entry/0/changes/0/value/messages/0")
        .filter(|value| !value.is_null())
    else {
        return Ok(None);
    };

    let from = message
        .get("from")
        .and_then(Value::as_str)
        .ok_or_else(|| GatewayError::Serde(serde::de::Error::custom("message.from eksik")))?
        .to_owned();
    let message_id = message.get("id").and_then(Value::as_str).map(str::to_owned);

    let mut incoming = IncomingMessage::new("whatsapp", from.clone(), from, String::new())
        .with_raw(payload.clone());
    if let Some(id) = message_id {
        incoming = incoming.with_id(id);
    }
    if let Some(context_id) = message.pointer("/context/id").and_then(Value::as_str) {
        incoming = incoming.with_reply_to(context_id.to_owned());
    }

    // Tip metin: text.body; medya tipleri: id (uploads) veya link.
    match message
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or_default()
    {
        "text" => {
            let body = message
                .pointer("/text/body")
                .and_then(Value::as_str)
                .unwrap_or_default();
            incoming.text = body.to_owned();
        }
        "image" | "audio" | "video" | "voice" | "document" | "sticker" => {
            if let Some(media) = message.get(
                message
                    .get("type")
                    .and_then(Value::as_str)
                    .unwrap_or_default(),
            ) {
                let default_mime = match message.get("type").and_then(Value::as_str) {
                    Some("image") => "image/jpeg",
                    Some("audio") | Some("voice") => "audio/ogg",
                    Some("video") => "video/mp4",
                    _ => "application/octet-stream",
                };
                let media_type = media
                    .get("mime_type")
                    .and_then(Value::as_str)
                    .unwrap_or(default_mime)
                    .to_owned();
                let url = media
                    .get("link")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
                    .unwrap_or_else(|| {
                        let id = media.get("id").and_then(Value::as_str).unwrap_or_default();
                        format!("whatsapp://file/{id}")
                    });
                incoming = incoming.with_attachment(Attachment::url(media_type, url));
            }
        }
        _ => {
            // Bilinmeyen tip: metin boş, payload raw içinde korunur.
        }
    }

    // Profil adı contacts'tan (display name).
    if let Some(name) = payload
        .pointer("/entry/0/changes/0/value/contacts/0/profile/name")
        .and_then(Value::as_str)
    {
        incoming.raw["display_name"] = Value::String(name.to_owned());
    }

    Ok(Some(incoming))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use serde_json::json;

    fn envelope(message: Value) -> Value {
        json!({
            "object": "whatsapp_business_account",
            "entry": [{
                "id": "WABA1",
                "changes": [{
                    "field": "messages",
                    "value": {
                        "messaging_product": "whatsapp",
                        "metadata": { "display_phone_number": "15550001111", "phone_number_id": "PN1" },
                        "contacts": [{ "profile": { "name": "Ali" }, "wa_id": "905551112233" }],
                        "messages": [message]
                    }
                }]
            }]
        })
    }

    #[test]
    fn parses_text_message_with_profile_name() {
        let payload = envelope(json!({
            "from": "905551112233",
            "id": "wamid.X",
            "timestamp": "1700000000",
            "type": "text",
            "text": { "body": "siparişim nerede?" }
        }));
        let incoming = parse(&payload).unwrap().unwrap();
        assert_eq!(incoming.channel, "whatsapp");
        assert_eq!(incoming.chat_id, "905551112233");
        assert_eq!(incoming.user_id, "905551112233");
        assert_eq!(incoming.text, "siparişim nerede?");
        assert_eq!(incoming.id.as_deref(), Some("wamid.X"));
        assert_eq!(incoming.raw["display_name"], json!("Ali"));
    }

    #[test]
    fn parses_media_message_and_reply_context() {
        let payload = envelope(json!({
            "from": "905551112233",
            "id": "wamid.Y",
            "type": "image",
            "image": { "id": "M1", "mime_type": "image/jpeg" },
            "context": { "id": "wamid.W" }
        }));
        let incoming = parse(&payload).unwrap().unwrap();
        assert!(incoming.text.is_empty());
        assert_eq!(incoming.reply_to.as_deref(), Some("wamid.W"));
        assert_eq!(incoming.attachments[0].media_type, "image/jpeg");
        assert_eq!(
            incoming.attachments[0].payload,
            hermes_core::MediaData::Url {
                url: "whatsapp://file/M1".to_owned(),
            }
        );
    }

    #[test]
    fn skips_status_callbacks() {
        // Teslim bildirimleri messages dizisinde görünmez; value.statuses taşır.
        let status_payload = json!({
            "entry": [{ "changes": [{ "value": { "statuses": [{ "status": "delivered" }] } }] }]
        });
        assert_eq!(parse(&status_payload).unwrap(), None);
    }
}
