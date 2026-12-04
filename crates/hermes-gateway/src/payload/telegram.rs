//! Telegram Bot API update payload'ı → [`IncomingMessage`].
//!
//! Referans: base-hermes `plugins/platforms/telegram` davranışı — yalnızca
//! `update.message` (ve metin/caption/medya) normalize edilir; edits ve
//! callback'ler `Ok(None)` ile sessizce atlanır.

use serde_json::Value;

use crate::error::GatewayError;
use crate::message::{Attachment, IncomingMessage};

/// Telegram `update` payload'ını normalize eder.
///
/// # Dönüş
/// * `Ok(None)` — update'te `message` yok (edited_message, callback_query…).
/// * `Ok(Some)` — normalize edilmiş mesaj (metin boş olabilir; medya eki
///   `caption`'ı metin olarak taşır).
///
/// # Hatalar
/// `message` var ama temel alanlar (chat/from) eksikse
/// [`GatewayError::Serde`] — parser sözleşme ihlali raporlar.
pub fn parse(update: &Value) -> Result<Option<IncomingMessage>, GatewayError> {
    let Some(message) = update.get("message") else {
        return Ok(None);
    };

    let chat_id = message
        .pointer("/chat/id")
        .and_then(Value::as_i64)
        .ok_or_else(|| GatewayError::Serde(serde::de::Error::custom("chat.id eksik")))?;
    let user_id = message
        .pointer("/from/id")
        .and_then(Value::as_i64)
        .ok_or_else(|| GatewayError::Serde(serde::de::Error::custom("from.id eksik")))?;
    let message_id = message
        .get("message_id")
        .and_then(Value::as_i64)
        .map(|v| v.to_string());

    // Metin önceliği: text → caption → boş.
    let text = message
        .get("text")
        .or_else(|| message.get("caption"))
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();

    let mut incoming =
        IncomingMessage::new("telegram", chat_id.to_string(), user_id.to_string(), text)
            .with_raw(update.clone());
    if let Some(id) = message_id {
        incoming = incoming.with_id(id);
    }
    if let Some(reply) = message
        .pointer("/reply_to_message/message_id")
        .and_then(Value::as_i64)
    {
        incoming = incoming.with_reply_to(reply.to_string());
    }

    // Foto: en büyük boyutu seç (dizi sırayla küçükten büyüğe gelir).
    if let Some(photos) = message.get("photo").and_then(Value::as_array) {
        if let Some(largest) = photos.last() {
            if let Some(file_id) = largest.get("file_id").and_then(Value::as_str) {
                incoming = incoming.with_attachment(Attachment::url(
                    "image/jpeg",
                    format!("telegram://file/{file_id}"),
                ));
            }
        }
    }
    // Tek-ek tipleri: document/voice/audio/video — MIME + file_id.
    for (field, default_mime) in [
        ("document", "application/octet-stream"),
        ("voice", "audio/ogg"),
        ("audio", "audio/mpeg"),
        ("video", "video/mp4"),
    ] {
        if let Some(payload) = message.get(field) {
            let media_type = payload
                .get("mime_type")
                .and_then(Value::as_str)
                .unwrap_or(default_mime)
                .to_owned();
            if let Some(file_id) = payload.get("file_id").and_then(Value::as_str) {
                incoming = incoming.with_attachment(Attachment::url(
                    media_type,
                    format!("telegram://file/{file_id}"),
                ));
            }
        }
    }

    Ok(Some(incoming))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use hermes_core::MediaData;
    use serde_json::json;

    #[test]
    fn parses_text_message_with_reply() {
        let update = json!({
            "update_id": 1,
            "message": {
                "message_id": 77,
                "from": { "id": 42, "is_bot": false, "first_name": "Ayşe" },
                "chat": { "id": -100123, "type": "group", "title": "Deneme" },
                "date": 1700000000,
                "text": "selam bot",
                "reply_to_message": { "message_id": 76, "text": "önceki" }
            }
        });
        let incoming = parse(&update).unwrap().unwrap();
        assert_eq!(incoming.channel, "telegram");
        assert_eq!(incoming.chat_id, "-100123");
        assert_eq!(incoming.user_id, "42");
        assert_eq!(incoming.text, "selam bot");
        assert_eq!(incoming.id.as_deref(), Some("77"));
        assert_eq!(incoming.reply_to.as_deref(), Some("76"));
        assert_eq!(incoming.raw, update);
        assert!(incoming.attachments.is_empty());
    }

    #[test]
    fn parses_caption_and_media_attachments() {
        let update = json!({
            "message": {
                "message_id": 9,
                "from": { "id": 7 },
                "chat": { "id": 7 },
                "photo": [
                    { "file_id": "small", "width": 90 },
                    { "file_id": "big", "width": 1280 }
                ],
                "caption": "manzara",
                "voice": { "file_id": "v1", "mime_type": "audio/ogg; codecs=opus" }
            }
        });
        let incoming = parse(&update).unwrap().unwrap();
        assert_eq!(incoming.text, "manzara");
        assert_eq!(incoming.attachments.len(), 2);
        assert_eq!(incoming.attachments[0].media_type, "image/jpeg");
        match &incoming.attachments[0].payload {
            MediaData::Url { url } => assert_eq!(url, "telegram://file/big"),
            other => panic!("beklenmeyen yük: {other:?}"),
        }
        assert_eq!(incoming.attachments[1].media_type, "audio/ogg; codecs=opus");
    }

    #[test]
    fn skips_non_message_updates() {
        assert_eq!(
            parse(&json!({ "update_id": 2, "edited_message": {} })).unwrap(),
            None
        );
        assert_eq!(
            parse(&json!({ "update_id": 3, "callback_query": {} })).unwrap(),
            None
        );
    }

    #[test]
    fn missing_chat_is_serde_error() {
        let update = json!({ "message": { "message_id": 1, "from": { "id": 1 } } });
        assert!(parse(&update).is_err());
    }
}
