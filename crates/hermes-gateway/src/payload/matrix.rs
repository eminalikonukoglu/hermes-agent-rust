//! Matrix `m.room.message` event payload'ı → [`IncomingMessage`].
//!
//! Referans: base-hermes `plugins/platforms/matrix` davranışı — Client-Server
//! API sync yanıtı ya da transcript event'i; `m.room.message` türündeki
//! `m.text`/`m.notice`/`m.emote` gövdeleri normalize edilir, `m.image` vb.
//! ek olarak taşınır.

use serde_json::Value;

use crate::error::GatewayError;
use crate::message::{Attachment, IncomingMessage};

/// Matrix room event'ini normalize eder.
///
/// # Hatalar
/// `m.room.message` ama `room_id`/`sender` eksikse [`GatewayError::Serde`].
pub fn parse(event: &Value) -> Result<Option<IncomingMessage>, GatewayError> {
    let event_type = event
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if event_type != "m.room.message" {
        return Ok(None);
    }

    let room_id = event
        .get("room_id")
        .and_then(Value::as_str)
        .ok_or_else(|| GatewayError::Serde(serde::de::Error::custom("room_id eksik")))?
        .to_owned();
    let sender = event
        .get("sender")
        .and_then(Value::as_str)
        .ok_or_else(|| GatewayError::Serde(serde::de::Error::custom("sender eksik")))?
        .to_owned();

    let content = event.get("content");
    let msgtype = content
        .and_then(|c| c.get("msgtype"))
        .and_then(Value::as_str)
        .unwrap_or("m.text");
    let text = content
        .and_then(|c| c.get("body"))
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();

    let mut incoming =
        IncomingMessage::new("matrix", room_id, sender, text).with_raw(event.clone());
    if let Some(event_id) = event.get("event_id").and_then(Value::as_str) {
        incoming = incoming.with_id(event_id.to_owned());
    }
    // Reply: in_reply_to.event_id (Matrix ilişki şeması; nokta, JSON pointer'da
    // özel karakter değildir).
    if let Some(reply) = event
        .pointer("/content/m.relates_to/m.in_reply_to/event_id")
        .and_then(Value::as_str)
    {
        incoming = incoming.with_reply_to(reply.to_owned());
    }
    // Medya mesajları: mxc:// URI'ları.
    if let Some(url) = content.and_then(|c| c.get("url")).and_then(Value::as_str) {
        let default_mime = match msgtype {
            "m.image" => "image/png",
            "m.audio" => "audio/ogg",
            "m.video" => "video/mp4",
            _ => "application/octet-stream",
        };
        let media_type = content
            .and_then(|c| c.get("info"))
            .and_then(|info| info.get("mimetype"))
            .and_then(Value::as_str)
            .unwrap_or(default_mime);
        incoming = incoming.with_attachment(Attachment::url(media_type, url));
    }

    Ok(Some(incoming))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use serde_json::json;

    #[test]
    fn parses_room_message_with_reply() {
        let event = json!({
            "type": "m.room.message",
            "event_id": "$ev3",
            "room_id": "!room:example.org",
            "sender": "@ali:example.org",
            "origin_server_ts": 1_700_000_000_000u64,
            "content": {
                "msgtype": "m.text",
                "body": "toplantı kaçta?"
            }
        });
        let incoming = parse(&event).unwrap().unwrap();
        assert_eq!(incoming.channel, "matrix");
        assert_eq!(incoming.chat_id, "!room:example.org");
        assert_eq!(incoming.user_id, "@ali:example.org");
        assert_eq!(incoming.text, "toplantı kaçta?");
        assert_eq!(incoming.id.as_deref(), Some("$ev3"));
        assert!(incoming.reply_to.is_none());
    }

    #[test]
    fn parses_media_message_with_mxc_url() {
        let event = json!({
            "type": "m.room.message",
            "room_id": "!r:x",
            "sender": "@b:y",
            "event_id": "$ev4",
            "content": {
                "msgtype": "m.image",
                "body": "ekran.png",
                "url": "mxc://x/abc",
                "info": { "mimetype": "image/png" },
                "m.relates_to": { "m.in_reply_to": { "event_id": "$ev1" } }
            }
        });
        let incoming = parse(&event).unwrap().unwrap();
        assert_eq!(incoming.reply_to.as_deref(), Some("$ev1"));
        assert_eq!(incoming.attachments.len(), 1);
        assert_eq!(incoming.attachments[0].media_type, "image/png");
        assert_eq!(
            incoming.attachments[0].payload,
            hermes_core::MediaData::Url {
                url: "mxc://x/abc".to_owned()
            }
        );
    }

    #[test]
    fn skips_state_and_receipt_events() {
        let state =
            json!({ "type": "m.room.name", "room_id": "!r", "sender": "@s", "content": {} });
        assert_eq!(parse(&state).unwrap(), None);
        let receipt = json!({ "type": "m.receipt", "content": {} });
        assert_eq!(parse(&receipt).unwrap(), None);
    }

    #[test]
    fn room_message_without_room_id_is_error() {
        let event = json!({ "type": "m.room.message", "sender": "@s", "content": { "msgtype": "m.text", "body": "x" } });
        assert!(parse(&event).is_err());
    }
}
