//! Mesaj normalizasyonu altın testleri (platform → `GatewayMessage`).
//!
//! Her platform için tek temsilî payload, tüm `IncomingMessage` alanlarına
//! tam-eşitlik (gold) doğrulamasıyla alınır; parser'lardaki alan kayması
//! (yeni alan ekleme/silme) burada görünür şekilde kırılır. Ham payload
//! `raw`'da kayıpsız taşınır (sözleşme: alan silme yok).

#![allow(clippy::unwrap_used, clippy::expect_used)]

use hermes_core::MediaData;
use hermes_gateway::{Attachment, GatewayMessage, IncomingMessage};

use serde_json::json;

#[test]
fn telegram_golden() {
    let update = json!({
        "update_id": 1,
        "message": {
            "message_id": 91,
            "from": { "id": 7, "is_bot": false, "first_name": "Ali" },
            "chat": { "id": 91, "type": "private" },
            "date": 1_700_000_000,
            "text": "merhaba bot",
            "reply_to_message": { "message_id": 90 }
        }
    });
    let golden = IncomingMessage::new("telegram", "91", "7", "merhaba bot")
        .with_id("91")
        .with_reply_to("90")
        .with_raw(update.clone());
    let parsed = hermes_gateway::payload::telegram::parse(&update)
        .unwrap()
        .unwrap();
    assert_eq!(parsed, golden);
    assert!(parsed.attachments.is_empty());
}

#[test]
fn telegram_media_golden_uses_pseudo_address() {
    let update = json!({
        "message": {
            "message_id": 92,
            "from": { "id": 7 },
            "chat": { "id": 91 },
            "photo": [
                { "file_id": "kucuk", "width": 90 },
                { "file_id": "buyuk", "width": 1280 }
            ],
            "caption": "manzara"
        }
    });
    let golden = IncomingMessage::new("telegram", "91", "7", "manzara")
        .with_id("92")
        .with_attachment(Attachment::url("image/jpeg", "telegram://file/buyuk"))
        .with_raw(update.clone());
    let parsed = hermes_gateway::payload::telegram::parse(&update)
        .unwrap()
        .unwrap();
    assert_eq!(parsed, golden);
    // Dosya kimlikleri sözde-adrestir; indirme adapter'ın işidir.
    assert!(matches!(
        parsed.attachments[0].payload,
        MediaData::Url { .. }
    ));
}

#[test]
fn discord_golden() {
    let event = json!({
        "t": "MESSAGE_CREATE",
        "s": 12,
        "op": 0,
        "d": {
            "id": "2001",
            "channel_id": "kanal-3",
            "author": { "id": "u-9", "username": "kerem", "bot": false },
            "content": "durum nedir",
            "attachments": [{
                "id": "a9",
                "url": "https://cdn.discordapp.com/x.png",
                "content_type": "image/png"
            }],
            "referenced_message": { "id": "1999" }
        }
    });
    let golden = IncomingMessage::new("discord", "kanal-3", "u-9", "durum nedir")
        .with_id("2001")
        .with_reply_to("1999")
        .with_attachment(Attachment::url(
            "image/png",
            "https://cdn.discordapp.com/x.png",
        ))
        .with_raw(event.clone());
    let parsed = hermes_gateway::payload::discord::parse(&event)
        .unwrap()
        .unwrap();
    assert_eq!(parsed, golden);
}

#[test]
fn slack_golden() {
    let envelope = json!({
        "type": "event_callback",
        "team_id": "T1",
        "event": {
            "type": "message",
            "channel": "C77",
            "user": "U5",
            "text": "thread durumu",
            "ts": "1700000123.000400",
            "thread_ts": "1700000100.000100"
        }
    });
    let golden = IncomingMessage::new("slack", "C77", "U5", "thread durumu")
        .with_id("1700000123.000400")
        .with_reply_to("1700000100.000100")
        .with_raw(envelope.clone());
    let parsed = hermes_gateway::payload::slack::parse(&envelope)
        .unwrap()
        .unwrap();
    assert_eq!(parsed, golden);
}

#[test]
fn matrix_golden() {
    let event = json!({
        "type": "m.room.message",
        "event_id": "$ev77",
        "room_id": "!oda:ornek.org",
        "sender": "@kullanici:ornek.org",
        "origin_server_ts": 1_700_000_000_000u64,
        "content": {
            "msgtype": "m.text",
            "body": "toplantı saati"
        }
    });
    let golden = IncomingMessage::new(
        "matrix",
        "!oda:ornek.org",
        "@kullanici:ornek.org",
        "toplantı saati",
    )
    .with_id("$ev77")
    .with_raw(event.clone());
    let parsed = hermes_gateway::payload::matrix::parse(&event)
        .unwrap()
        .unwrap();
    assert_eq!(parsed, golden);
}

#[test]
fn whatsapp_golden() {
    let payload = json!({
        "object": "whatsapp_business_account",
        "entry": [{
            "id": "WABA1",
            "changes": [{
                "field": "messages",
                "value": {
                    "messaging_product": "whatsapp",
                    "metadata": { "display_phone_number": "15550001111", "phone_number_id": "PN1" },
                    "contacts": [{ "profile": { "name": "Veli" }, "wa_id": "905550000000" }],
                    "messages": [{
                        "from": "905550000000",
                        "id": "wamid.G",
                        "timestamp": "1700000055",
                        "type": "text",
                        "text": { "body": "destek lazım" }
                    }]
                }
            }]
        }]
    });
    // Parser görünen adı raw'a yazar (gold'da aynen yansır).
    let mut raw = payload.clone();
    raw["display_name"] = json!("Veli");
    let golden = IncomingMessage::new("whatsapp", "905550000000", "905550000000", "destek lazım")
        .with_id("wamid.G")
        .with_raw(raw);
    let parsed = hermes_gateway::payload::whatsapp::parse(&payload)
        .unwrap()
        .unwrap();
    assert_eq!(parsed, golden);
}

#[test]
fn generic_golden() {
    let payload = json!({
        "channel": "monitor",
        "chat_id": "ops",
        "user_id": "svc",
        "text": "uyarı",
        "id": "g1",
        "reply_to": "g0",
        "attachments": [
            { "media_type": "image/png", "payload": { "kind": "url", "url": "https://x/f.png" } }
        ]
    });
    let golden = IncomingMessage::new("monitor", "ops", "svc", "uyarı")
        .with_id("g1")
        .with_reply_to("g0")
        .with_attachment(Attachment::url("image/png", "https://x/f.png"))
        .with_raw(payload.clone());
    let parsed = hermes_gateway::payload::generic::parse(&payload)
        .unwrap()
        .unwrap();
    assert_eq!(parsed, golden);
}

#[test]
fn gateway_message_alias_matches_incoming_type() {
    // "platform → GatewayMessage" sözleşmesinin tip düzeyinde kanıtı:
    // takma ad IncomingMessage ile birebir aynı tiptir (aynı değer iki
    // isimle geçebilir; runtime farkı yoktur).
    fn takes_gateway(message: GatewayMessage) -> String {
        message.text
    }
    let incoming = IncomingMessage::new("telegram", "42", "u", "aynı tip");
    assert_eq!(takes_gateway(incoming), "aynı tip");
}
