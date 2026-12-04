//! Discord gateway event payload'ı → [`IncomingMessage`].
//!
//! Referans: Discord gateway `MESSAGE_CREATE` dispatch olayı (bot kullanıcı
//! mesajlarını `message.create` diye de raporlayabilir; `t` alanı
//! esneklik için küçük/büyük harf duyarsız karşılaştırılır).

use serde_json::Value;

use crate::error::GatewayError;
use crate::message::{Attachment, IncomingMessage};

/// Discord gateway event'ini normalize eder.
///
/// Yalnızca `MESSAGE_CREATE` ele alınır; diğer olaylar ve bot'un kendi
/// mesajları (`author.bot = true`) `Ok(None)` döner.
///
/// # Hatalar
/// `MESSAGE_CREATE` ama temel alanlar eksikse [`GatewayError::Serde`].
pub fn parse(event: &Value) -> Result<Option<IncomingMessage>, GatewayError> {
    let event_type = event.get("t").and_then(Value::as_str).unwrap_or_default();
    if !event_type.eq_ignore_ascii_case("message_create") {
        return Ok(None);
    }

    let data = event
        .get("d")
        .ok_or_else(|| GatewayError::Serde(serde::de::Error::custom("MESSAGE_CREATE d eksik")))?;

    // Bot kendi mesajı → normalize edilmez (echo döngüsü engeli).
    if data
        .pointer("/author/bot")
        .and_then(Value::as_bool)
        .unwrap_or(false)
    {
        return Ok(None);
    }

    let chat_id = data
        .get("channel_id")
        .and_then(Value::as_str)
        .ok_or_else(|| GatewayError::Serde(serde::de::Error::custom("channel_id eksik")))?
        .to_owned();
    let user_id = data
        .pointer("/author/id")
        .and_then(Value::as_str)
        .ok_or_else(|| GatewayError::Serde(serde::de::Error::custom("author.id eksik")))?
        .to_owned();

    let text = data
        .get("content")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();

    let mut incoming =
        IncomingMessage::new("discord", chat_id, user_id, text).with_raw(event.clone());
    if let Some(id) = data.get("id").and_then(Value::as_str) {
        incoming = incoming.with_id(id.to_owned());
    }
    if let Some(reply) = data
        .pointer("/referenced_message/id")
        .and_then(Value::as_str)
    {
        incoming = incoming.with_reply_to(reply.to_owned());
    }
    for attachment in data
        .get("attachments")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let Some(url) = attachment.get("url").and_then(Value::as_str) else {
            continue;
        };
        let media_type = attachment
            .get("content_type")
            .and_then(Value::as_str)
            .unwrap_or("application/octet-stream");
        incoming = incoming.with_attachment(Attachment::url(media_type, url));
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
    fn parses_message_create_with_reply_and_attachment() {
        let event = json!({
            "t": "MESSAGE_CREATE",
            "s": 11,
            "op": 0,
            "d": {
                "id": "1002",
                "channel_id": "ch-9",
                "author": { "id": "u-5", "username": "kerem", "bot": false },
                "content": "ping",
                "attachments": [{
                    "id": "a1",
                    "url": "https://cdn.discordapp.com/f.png",
                    "content_type": "image/png"
                }],
                "referenced_message": { "id": "1000", "content": "önceki" }
            }
        });
        let incoming = parse(&event).unwrap().unwrap();
        assert_eq!(incoming.channel, "discord");
        assert_eq!(incoming.chat_id, "ch-9");
        assert_eq!(incoming.user_id, "u-5");
        assert_eq!(incoming.text, "ping");
        assert_eq!(incoming.id.as_deref(), Some("1002"));
        assert_eq!(incoming.reply_to.as_deref(), Some("1000"));
        assert_eq!(incoming.attachments.len(), 1);
        match &incoming.attachments[0].payload {
            MediaData::Url { url } => assert_eq!(url, "https://cdn.discordapp.com/f.png"),
            other => panic!("beklenmeyen yük: {other:?}"),
        }
    }

    #[test]
    fn skips_non_message_events_and_bots() {
        assert_eq!(
            parse(&json!({ "t": "TYPING_START", "d": {} })).unwrap(),
            None
        );
        let bot_message = json!({
            "t": "MESSAGE_CREATE",
            "d": { "channel_id": "c", "author": { "id": "b", "bot": true }, "content": "!" }
        });
        assert_eq!(parse(&bot_message).unwrap(), None);
    }

    #[test]
    fn message_create_without_d_is_error() {
        assert!(parse(&json!({ "t": "MESSAGE_CREATE" })).is_err());
    }
}
