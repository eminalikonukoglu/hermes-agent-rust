//! Slack Events API payload'ı → [`IncomingMessage`].
//!
//! Referans: `event_callback` zarfı + `event.type == "message"`. Yıldız-
//! çubuk mesajlar (`subtype`'lı düzenleme/silme) normalize edilmez;
//! `url_verification` handshake'si de `Ok(None)` döner (HTTP katmanı
//! yanıtlar — bkz. `crate::inbound`).

use serde_json::Value;

use crate::error::GatewayError;
use crate::message::{Attachment, IncomingMessage};

/// Slack Events API zarfını normalize eder.
///
/// Thread yanıtları `thread_ts` ile, kalıcı bağlantılı dosyalar
/// `url_private` ile taşınır.
///
/// # Hatalar
/// `event_callback` ama `event` nesnesi eksikse [`GatewayError::Serde`].
pub fn parse(envelope: &Value) -> Result<Option<IncomingMessage>, GatewayError> {
    let event_type = envelope
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if event_type != "event_callback" {
        return Ok(None);
    }

    let event = envelope.get("event").ok_or_else(|| {
        GatewayError::Serde(serde::de::Error::custom("event_callback event eksik"))
    })?;
    if event.get("type").and_then(Value::as_str) != Some("message") {
        return Ok(None);
    }
    // Düzenleme/silme/alt-tipli mesajlar normalize edilmez.
    if event.get("subtype").is_some() {
        return Ok(None);
    }
    // Bot mesajları (bot_id varsa) echo döngüsünü engellemek için atlanır.
    if event.get("bot_id").is_some() {
        return Ok(None);
    }

    let Some(chat_id) = event.get("channel").and_then(Value::as_str) else {
        return Ok(None);
    };
    let Some(user_id) = event.get("user").and_then(Value::as_str) else {
        return Ok(None);
    };
    let text = event
        .get("text")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();

    let mut incoming =
        IncomingMessage::new("slack", chat_id, user_id, text).with_raw(envelope.clone());
    if let Some(ts) = event.get("ts").and_then(Value::as_str) {
        incoming = incoming.with_id(ts.to_owned());
    }
    if let Some(thread) = event.get("thread_ts").and_then(Value::as_str) {
        incoming = incoming.with_reply_to(thread.to_owned());
    }
    for file in event
        .get("files")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let Some(url) = file.get("url_private").and_then(Value::as_str) else {
            continue;
        };
        let media_type = file
            .get("mimetype")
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
    use serde_json::json;

    #[test]
    fn parses_event_callback_thread_message() {
        let envelope = json!({
            "type": "event_callback",
            "team_id": "T1",
            "event": {
                "type": "message",
                "channel": "C0123",
                "user": "U42",
                "text": "durum ne?",
                "ts": "1700000001.000100",
                "thread_ts": "1700000000.000100",
                "files": [
                    { "url_private": "https://files.slack.com/f.pdf", "mimetype": "application/pdf" }
                ]
            }
        });
        let incoming = parse(&envelope).unwrap().unwrap();
        assert_eq!(incoming.channel, "slack");
        assert_eq!(incoming.chat_id, "C0123");
        assert_eq!(incoming.user_id, "U42");
        assert_eq!(incoming.text, "durum ne?");
        assert_eq!(incoming.id.as_deref(), Some("1700000001.000100"));
        assert_eq!(incoming.reply_to.as_deref(), Some("1700000000.000100"));
        assert_eq!(incoming.attachments[0].media_type, "application/pdf");
    }

    #[test]
    fn skips_handshake_edits_and_bot_messages() {
        let handshake = json!({ "type": "url_verification", "challenge": "x" });
        assert_eq!(parse(&handshake).unwrap(), None);

        let edited = json!({
            "type": "event_callback",
            "event": { "type": "message", "channel": "C", "user": "U", "subtype": "message_changed", "text": "" }
        });
        assert_eq!(parse(&edited).unwrap(), None);

        let bot = json!({
            "type": "event_callback",
            "event": { "type": "message", "channel": "C", "user": "U", "bot_id": "B1", "text": "selam" }
        });
        assert_eq!(parse(&bot).unwrap(), None);
    }

    #[test]
    fn event_callback_without_event_is_error() {
        assert!(parse(&json!({ "type": "event_callback" })).is_err());
    }
}
