//! Kanal mesaj tipleri ve [`hermes_core::Message`] dönüşümleri.
//!
//! PLAN §11 "Message normalization": her kanaldan gelen ham payload önce
//! [`IncomingMessage`]'a normalize edilir, sonra [`IncomingMessage::into_core_message`]
//! ile çekirdek sözleşmesine ([`hermes_core::Message`]) çevrilir. Giden uçta
//! [`OutgoingMessage::from_core_message`] assistant yanıtını kanal zarfına
//! sarar.
//!
//! `reply_to` çekirdek `Message`'a taşınmaz: threading kanal-özik bir kavramdır
//! (Telegram `reply_to_message_id`, Slack `thread_ts`, Discord
//! `message_reference`) ve yalnızca giden zarfta anlamlıdır; ham payload
//! [`IncomingMessage::raw`] içinde kayıpsız durur.

use hermes_core::{ContentBlock, MediaData, Message, Role};
use serde::{Deserialize, Serialize};

/// PLAN §11'deki "GatewayMessage" kavramının crate-içi adı:
/// normalizasyon hedefi [`IncomingMessage`]'dır; takma ad doküman/
/// entegrasyon metinlerindeki isimle eşleşmeyi korur.
pub type GatewayMessage = IncomingMessage;

/// Gelen mesajla gelen ikili/uzak içerik parçası.
///
/// Yük [`hermes_core::MediaData`] sözleşmesini kullanır: satır içi base64
/// veya URL. Platform dosya kimlikleri (ör. Telegram `file_id`) doğrudan
/// indirilebilir URL olmadığından `<platform>://file/<id>` sözde-adresiyle
/// [`MediaData::Url`] olarak taşınır; gerçek indirme platform adapter'ının
/// (Phase 3+) işidir.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Attachment {
    /// MIME türü (ör. `image/png`, `audio/ogg`, `application/pdf`).
    pub media_type: String,
    /// Yük: base64 satır içi veya (platform-)referans URL.
    pub payload: MediaData,
}

impl Attachment {
    /// Uzak-referanslı ek oluşturur.
    #[must_use]
    pub fn url(media_type: impl Into<String>, url: impl Into<String>) -> Self {
        Self {
            media_type: media_type.into(),
            payload: MediaData::Url { url: url.into() },
        }
    }

    /// Satır içi base64 ek oluşturur.
    #[must_use]
    pub fn base64(media_type: impl Into<String>, data: impl Into<String>) -> Self {
        Self {
            media_type: media_type.into(),
            payload: MediaData::Base64 { data: data.into() },
        }
    }

    /// Ek çekirdek [`ContentBlock`]'a çevrilir.
    ///
    /// Çekirdek v0 içerik evreni yalnız `Image`/`Audio` taşıdığından diğer
    /// MIME'ler `Extension` (vendor `gateway`) bloğu olarak aktarılır —
    /// bilgi korunur, çekirdek genişlemesi ADR 0005 dar bel barına takılır.
    #[must_use]
    pub fn to_content_block(&self) -> ContentBlock {
        match self.media_type.as_str() {
            media if media.starts_with("image/") => ContentBlock::Image {
                media_type: media.to_owned(),
                data: self.payload.clone(),
            },
            media if media.starts_with("audio/") => ContentBlock::Audio {
                media_type: media.to_owned(),
                data: self.payload.clone(),
            },
            media => ContentBlock::Extension {
                vendor: "gateway".to_owned(),
                payload: serde_json::json!({
                    "kind": "file",
                    "media_type": media,
                    "payload": self.payload,
                }),
            },
        }
    }
}

/// Normalize edilmiş gelen kanal mesajı.
///
/// Alanlar PLAN §11 "Message normalization" sözleşmesidir; tüm platform
/// parser'ları ([`crate::payload`]) bu yapıyı üretir.
///
/// Not: PLAN §11 metninde bu tipe "GatewayMessage" denir; crate içinde
/// [`GatewayMessage`] takma adı aynı tipi gösterir.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct IncomingMessage {
    /// Kanal adı (`"telegram"`, `"discord"`, …).
    pub channel: String,
    /// Sohbet/grup kimliği (kanal ölçeğinde tekil).
    pub chat_id: String,
    /// Gönderen kullanıcı kimliği.
    pub user_id: String,
    /// Düz metin gövde (ek başlıkları dahil değil; ek yoksa boş olabilir).
    pub text: String,
    /// Ekli medya/dosyalar.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<Attachment>,
    /// Yanıtlanan mesajın platform kimliği (threading).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply_to: Option<String>,
    /// Ham platform payload'ı — kayıpsız arşiv; ileri normalize denemeleri
    /// ve `display_name` gibi kanal-özik alanlar buradan okunur.
    pub raw: serde_json::Value,
    /// Platform mesaj kimliği (dedup/receipt korelasyonu için).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
}

impl IncomingMessage {
    /// Metin-tabanlı temel gelen mesaj; `raw` boş nesne, `id` `None`.
    #[must_use]
    pub fn new(
        channel: impl Into<String>,
        chat_id: impl Into<String>,
        user_id: impl Into<String>,
        text: impl Into<String>,
    ) -> Self {
        Self {
            channel: channel.into(),
            chat_id: chat_id.into(),
            user_id: user_id.into(),
            text: text.into(),
            attachments: Vec::new(),
            reply_to: None,
            raw: serde_json::Value::Object(serde_json::Map::new()),
            id: None,
        }
    }

    /// Ek ekleyen akıcı kurucu.
    #[must_use]
    pub fn with_attachment(mut self, attachment: Attachment) -> Self {
        self.attachments.push(attachment);
        self
    }

    /// Threading hedefi ekleyen akıcı kurucu.
    #[must_use]
    pub fn with_reply_to(mut self, reply_to: impl Into<String>) -> Self {
        self.reply_to = Some(reply_to.into());
        self
    }

    /// Platform mesaj kimliği ekleyen akıcı kurucu.
    #[must_use]
    pub fn with_id(mut self, id: impl Into<String>) -> Self {
        self.id = Some(id.into());
        self
    }

    /// Ham payload'ı ekleyen akıcı kurucu.
    #[must_use]
    pub fn with_raw(mut self, raw: serde_json::Value) -> Self {
        self.raw = raw;
        self
    }

    /// Çekirdek sözleşmeye çevirir: metin bloğu (boş değilse) + ek blokları.
    #[must_use]
    pub fn into_core_message(self) -> Message {
        let mut content = Vec::with_capacity(self.attachments.len() + 1);
        if !self.text.is_empty() {
            content.push(ContentBlock::text(self.text.clone()));
        }
        for attachment in &self.attachments {
            content.push(attachment.to_content_block());
        }
        Message {
            id: None,
            role: Role::User,
            content,
            tool_calls: None,
            tool_call_id: None,
            name: None,
        }
    }
}

/// Giden kanal zarfı: platforma gönderilecek yanıt.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OutgoingMessage {
    /// Hedef kanal (`"telegram"`, …).
    pub channel: String,
    /// Hedef sohbet.
    pub chat_id: String,
    /// Gönderilecek metin.
    pub text: String,
    /// Yanıtlanacak platform mesaj kimliği (threading).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply_to: Option<String>,
    /// Ekler (v0 göndericiler metin önceliklidir; ek desteği Phase 3+).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<Attachment>,
    /// İdempotency anahtarı: aynı mantıksal mesajın tekrar gönderimlerinde
    /// AYNI anahtar verilir; [`crate::reliable::ReliableOutboundSender`]
    /// başarıdan sonra teslim makbuzunu önbelleğler ve aynı anahtarlı
    /// yeniden gönderimde platforma Dokunmadan makbuzu döndürür
    /// (at-least-once retry'ın çift-gönderim riskine kapı).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub idempotency_key: Option<String>,
}

impl OutgoingMessage {
    /// Yeni giden zarf.
    #[must_use]
    pub fn new(
        channel: impl Into<String>,
        chat_id: impl Into<String>,
        text: impl Into<String>,
    ) -> Self {
        Self {
            channel: channel.into(),
            chat_id: chat_id.into(),
            text: text.into(),
            reply_to: None,
            attachments: Vec::new(),
            idempotency_key: None,
        }
    }

    /// Çekirdek assistant mesajını giden zarfa sarar: tüm metin blokları
    /// birleştirilir; ekler/threading çekirdek `Message`'da yaşamadığından
    /// burada boştur.
    #[must_use]
    pub fn from_core_message(
        channel: impl Into<String>,
        chat_id: impl Into<String>,
        message: &Message,
    ) -> Self {
        Self::new(channel, chat_id, message.text())
    }

    /// Threading hedefi ekleyen akıcı kurucu.
    #[must_use]
    pub fn with_reply_to(mut self, reply_to: impl Into<String>) -> Self {
        self.reply_to = Some(reply_to.into());
        self
    }

    /// İdempotency anahtarı ekleyen akıcı kurucu (tekrar-güvenli gönderim).
    #[must_use]
    pub fn with_idempotency_key(mut self, key: impl Into<String>) -> Self {
        self.idempotency_key = Some(key.into());
        self
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use serde_json::json;

    #[test]
    fn gateway_message_alias_is_incoming() {
        // PLAN §11 metnindeki "GatewayMessage" adı crate'te IncomingMessage
        // olarak yaşar; takma ad entegrasyon dokümanlarıyla eşleşmeyi korur.
        let gateway: GatewayMessage = IncomingMessage::new("telegram", "42", "u", "merhaba");
        assert_eq!(gateway.text, "merhaba");
    }

    #[test]
    fn incoming_to_core_message_text_only() {
        let incoming = IncomingMessage::new("telegram", "42", "u1", "merhaba dünya");
        let core = incoming.into_core_message();
        assert_eq!(core.role, Role::User);
        assert_eq!(core.text(), "merhaba dünya");
        assert!(core.tool_calls().is_none());
    }

    #[test]
    fn incoming_to_core_message_with_attachments() {
        let incoming = IncomingMessage::new("discord", "c1", "u1", "foto")
            .with_attachment(Attachment::url("image/png", "https://cdn.example/img.png"))
            .with_attachment(Attachment::base64("audio/wav", "aGVsbG8="))
            .with_attachment(Attachment::url("application/pdf", "telegram://file/123"));

        let core = incoming.into_core_message();
        assert_eq!(core.content.len(), 4);
        assert_eq!(core.content[0].as_text(), Some("foto"));
        assert!(matches!(
            &core.content[1],
            ContentBlock::Image { media_type, .. } if media_type == "image/png"
        ));
        assert!(matches!(
            &core.content[2],
            ContentBlock::Audio { media_type, .. } if media_type == "audio/wav"
        ));
        // Dosya MIME'i çekirdekte Extension vendor "gateway" ile taşınır.
        match &core.content[3] {
            ContentBlock::Extension { vendor, payload } => {
                assert_eq!(vendor, "gateway");
                assert_eq!(payload["media_type"], json!("application/pdf"));
            }
            other => panic!("beklenmeyen blok: {other:?}"),
        }
    }

    #[test]
    fn incoming_serde_round_trip_minimal() {
        let incoming = IncomingMessage::new("slack", "C1", "U1", "slacking");
        let json = serde_json::to_string(&incoming).unwrap();
        let back: IncomingMessage = serde_json::from_str(&json).unwrap();
        assert_eq!(back, incoming);
        // Opsiyonel alanlar JSON'da yok.
        assert!(!json.contains("reply_to"));
        assert!(!json.contains("attachments"));
    }

    #[test]
    fn outgoing_from_core_message_concatenates_text_blocks() {
        let core = Message {
            content: vec![
                ContentBlock::text("parça bir"),
                ContentBlock::text(" parça iki"),
            ],
            ..Message::default()
        };
        let outgoing = OutgoingMessage::from_core_message("telegram", "42", &core);
        assert_eq!(outgoing.channel, "telegram");
        assert_eq!(outgoing.chat_id, "42");
        assert_eq!(outgoing.text, "parça bir parça iki");
        assert!(outgoing.attachments.is_empty());
        assert!(outgoing.idempotency_key.is_none());
        assert_eq!(
            OutgoingMessage::from_core_message("discord", "c", &Message::default()).text,
            ""
        );
    }

    /// İdempotency anahtarı: builder koyar; serde round-trip'i korur;
    /// anahtarsız zarf JSON'da alanı taşımaz (yüzyüze uyumluluk).
    #[test]
    fn outgoing_idempotency_key_builder_and_serde() {
        let keyed =
            OutgoingMessage::new("telegram", "42", "selam").with_idempotency_key("telegram:42:9");
        assert_eq!(keyed.idempotency_key.as_deref(), Some("telegram:42:9"));
        let json = serde_json::to_string(&keyed).unwrap();
        let back: OutgoingMessage = serde_json::from_str(&json).unwrap();
        assert_eq!(back, keyed);

        let plain = OutgoingMessage::new("telegram", "42", "selam");
        assert!(
            !serde_json::to_string(&plain)
                .unwrap()
                .contains("idempotency_key")
        );
        assert_eq!(plain.idempotency_key, None);
    }
}
