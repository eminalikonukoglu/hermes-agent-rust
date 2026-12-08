//! REST kanalı (PLAN §11 "REST API" girişi; çekirdek, feature'sız).
//!
//! HTTP sunucu katmanı ([`hermes-api`]) alanı REST endpoint'lerini kurmaktır;
//! burada çerçeve-bağımsız kanal durumu yaşar:
//! * **Gelen:** HTTP katmanı gövde JSON'unu [`RestChannel::push`] ile kanala
//!   verir; genel zarf şeması ([`crate::payload::generic`]) normalize edilir.
//!   Kimlik doğrulama (API key) HTTP katmanının işidir (PLAN §14).
//! * **Giden:** agent yanıtları adapter'ın göndericisiyle kanal içi posta
//!   kutusuna yazılır; HTTP katmanı [`RestChannel::take_replies`] ile
//!   sırayla boşaltır (poll-yanıt deseni; SSE/streaming Phase 3+ işi).
//!
//! Posta kutusu anahtarı `chat_id`'dir: REST kanalında oturum tarafsız
//! yanıtlar için çağıran kendi korelasyonunu (`chat_id`) taşır.
//!
//! Not: REST gideni [`crate::reliable::ReliableOutboundSender`] ile
//! **sarılmaz** — bilinçli karar (Phase 4/J5 gözden geçirmesi; karar
//! değişmedi, gerekçe genişletildi):
//!
//! 1. **Gönderim = bellek-içi kutu yazması.** `ReliableOutboundSender`'ın
//!    çözdüğü arızalar (ağ hatası, 429, sunucu 5xx) REST gideninde yoktur:
//!    kutu yazması ya başarır ya da yazma hatasıyla anında yüzeylenir.
//!    Retry politikasının anlamı biter — tekrar denemek aynı kilitli
//!    mutex'i yeniden denemektir.
//! 2. **Hız sınırı poll-tüketicisini açlıktan öldürür.** Kova REST'in
//!    kendisini sınırlamaz; aynı kanal adını paylaşan poll-döngülerini ve
//!    yüksek frekanslı istemcileri kilitlerdi. Yanıt kutusu
//!    `MAX_REPLIES_PER_CHAT` ile kendi bounded büyümesini zaten uygular
//!    (ADR 0002).
//! 3. **DeliveryTracker semantiği oturum-tabanlı değildir.** REST çağrısı
//!    kısa-ömürlü HTTP isteğidir; "sonra tekrar dene" hedefi (pending
//!    kayıt + `flush_due`) HTTP yanıtını bekleyen istemci için anlamsızdır
//!    — isteğe yanıt ya şu an ya hiç.
//! 4. **İdempotency (Phase 4/J6) ile birleşim gereksiz.** Makbuz
//!    önbelleği aynı mantıksal gönderimin çift platform-yazmasını
//!    önler; REST'te çift kutu-yazması korelasyonun istemci sorumluluğu
//!    (`chat_id`) altındadır ve kutu zaten kanal başına sınırlıdır.
//!
//! Eğer ileride REST gidenine webhook-vari "push-to-callback" davranışı
//! eklenirse (satır-arası karar: o zaman uç gerçekten ağ çağrısı olur), bu
//! sarım yeniden değerlendirilmelidir — kapı `RestChannel`'ın giden
//! göndericisi değiştiğinde açık kalır.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use serde_json::Value;

use crate::adapter::PushInboundSource;
use crate::error::GatewayError;
use crate::message::{IncomingMessage, OutgoingMessage};
use crate::platform::PlatformAdapter;
use crate::sender::webhook::GenericWebhookSender;
use crate::sender::{DeliveryReceipt, OutboundSender};
use crate::util::now_unix_ms;

/// Posta kutusu başına maksimum birikmiş yanıt; aşımında en eskisi düşer
/// (yutansız büyüme — tüketmeyen istemci belleği şişiremez).
const MAX_REPLIES_PER_CHAT: usize = 64;

/// REST kanalı: push-gelen + posta kutusu giden.
///
/// `Clone` alanlar `Arc` paylaşımlıdır: klonlar aynı arabellek/posta kutusunu
/// görür (HTTP katmanı + adapter aynı nesneyi paylaşır).
#[derive(Debug, Clone)]
pub struct RestChannel {
    source: Arc<PushInboundSource>,
    replies: Arc<Mutex<HashMap<String, VecDeque<String>>>>,
}

impl Default for RestChannel {
    fn default() -> Self {
        Self::new()
    }
}

impl RestChannel {
    /// Yeni kanal (arabellek 64; ADR 0002 bounded).
    #[must_use]
    pub fn new() -> Self {
        Self {
            source: Arc::new(PushInboundSource::new("rest", 64)),
            replies: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    /// HTTP katmanı gövdeyi verir; normalize edilen mesaj arabelleğe yazılır
    /// ve kopyası döner (yanıt/logging için).
    ///
    /// # Hatalar
    /// Şema ihlali [`GatewayError::Serde`] (chat_id/user_id zorunlu);
    /// arabellek kapalıysa [`GatewayError::Other`].
    pub async fn push(&self, payload: &Value) -> Result<IncomingMessage, GatewayError> {
        // Parser Option döndürür (mesaj olmayan zarflar için None); REST
        // kanalında mesaj-olmayan gövde şema ihlalidir.
        let Some(incoming) = crate::payload::generic::parse(payload)? else {
            return Err(GatewayError::Other("rest zarfı mesaj üretmedi".into()));
        };
        self.source
            .sender()
            .send(incoming.clone())
            .await
            .map_err(|_| GatewayError::Other("rest arabelleği kapandı".into()))?;
        Ok(incoming)
    }

    /// `chat_id` için birikmiş yanıtları sırayla boşaltır (serileştirilmiş
    /// giden zarf JSON'ları).
    #[must_use]
    pub fn take_replies(&self, chat_id: &str) -> Vec<String> {
        match self.replies.lock() {
            Ok(mut replies) => replies
                .get_mut(chat_id)
                .map(|queue| queue.drain(..).collect::<Vec<String>>())
                .unwrap_or_default(),
            Err(_) => Vec::new(),
        }
    }
}

#[async_trait]
impl PlatformAdapter for RestChannel {
    fn channel(&self) -> &str {
        "rest"
    }

    fn source(&self) -> Option<Arc<dyn crate::adapter::InboundSource>> {
        Some(self.source.clone())
    }

    fn sender(&self) -> Arc<dyn OutboundSender> {
        Arc::new(RestSender {
            replies: Arc::clone(&self.replies),
        })
    }
}

/// REST gideni: yanıt zarfını kanalın posta kutusuna yazar.
///
/// REST'te "gönderim" platform çağrısı değil kutu-yazmadır; makbuz id'si
/// yoktur. Kuyruk doluysa (istemiçi tüketmiyor) en eski yanıt düşer ve
/// `warn` loglanır — gönderim asla bloklamaz.
struct RestSender {
    replies: Arc<Mutex<HashMap<String, VecDeque<String>>>>,
}

#[async_trait]
impl OutboundSender for RestSender {
    fn channel(&self) -> &str {
        "rest"
    }

    async fn send(&self, message: OutgoingMessage) -> Result<DeliveryReceipt, GatewayError> {
        let body = GenericWebhookSender::build_body(&message);
        match serde_json::to_string(&body) {
            Ok(line) => match self.replies.lock() {
                Ok(mut replies) => {
                    let queue = replies.entry(message.chat_id.clone()).or_default();
                    while queue.len() >= MAX_REPLIES_PER_CHAT {
                        queue.pop_front();
                        tracing::warn!(
                            chat = %message.chat_id,
                            "rest posta kutusu taştı; en eski yanıt düşürüldü"
                        );
                    }
                    queue.push_back(line);
                }
                Err(_) => {
                    return Err(GatewayError::Other("rest posta kutusu kilitlendi".into()));
                }
            },
            Err(error) => return Err(GatewayError::Serde(error)),
        }
        Ok(DeliveryReceipt {
            message_id: None,
            sent_at_ms: now_unix_ms(),
        })
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use serde_json::json;
    use std::time::Duration;

    #[tokio::test]
    async fn push_normalizes_generic_envelope_into_source() {
        let channel = RestChannel::new();
        let mut subscription = channel.source().unwrap().subscribe().unwrap();

        let incoming = channel
            .push(&json!({
                "channel": "rest",
                "chat_id": "ops-1",
                "user_id": "svc-web",
                "text": "uyarı: disk %92"
            }))
            .await
            .unwrap();
        assert_eq!(incoming.channel, "rest");
        assert_eq!(incoming.text, "uyarı: disk %92");

        let received = subscription.recv().await.unwrap();
        assert_eq!(received.user_id, "svc-web");
    }

    #[tokio::test]
    async fn push_rejects_missing_required_fields() {
        let channel = RestChannel::new();
        let error = channel.push(&json!({ "user_id": "u" })).await.unwrap_err();
        assert!(matches!(error, GatewayError::Serde(_)));
    }

    #[tokio::test]
    async fn adapter_sender_queues_replies_per_chat_and_take_drains() {
        let channel = RestChannel::new();
        let adapter: Arc<dyn PlatformAdapter> = Arc::new(channel.clone());
        assert_eq!(adapter.channel(), "rest");

        adapter
            .sender()
            .send(OutgoingMessage::new("rest", "ops-1", "birinci"))
            .await
            .unwrap();
        adapter
            .sender()
            .send(OutgoingMessage::new("rest", "ops-1", "ikinci"))
            .await
            .unwrap();
        adapter
            .sender()
            .send(OutgoingMessage::new("rest", "ops-2", "diğer sohbet"))
            .await
            .unwrap();

        let drained = channel.take_replies("ops-1");
        assert_eq!(drained.len(), 2);
        let first: Value = serde_json::from_str(&drained[0]).unwrap();
        assert_eq!(first["text"], json!("birinci"));
        assert_eq!(first["chat_id"], json!("ops-1"));
        // Boşaltıldı; ikinci çekim boş.
        assert!(channel.take_replies("ops-1").is_empty());
        assert_eq!(channel.take_replies("ops-2").len(), 1);
    }

    #[tokio::test]
    async fn overflowing_mailbox_drops_oldest_without_blocking() {
        let channel = RestChannel::new();
        let adapter: Arc<dyn PlatformAdapter> = Arc::new(channel.clone());
        let sender = adapter.sender();

        for turn in 0..(MAX_REPLIES_PER_CHAT + 5) {
            sender
                .send(OutgoingMessage::new("rest", "chat", format!("m{turn}")))
                .await
                .unwrap();
        }
        let drained = channel.take_replies("chat");
        assert_eq!(drained.len(), MAX_REPLIES_PER_CHAT);
        // İlk 5 düşmüş: kalan sıra en yeniden başlar.
        let last: Value = serde_json::from_str(&drained[drained.len() - 1]).unwrap();
        assert_eq!(
            last["text"],
            json!(format!("m{}", MAX_REPLIES_PER_CHAT + 4))
        );
        let first: Value = serde_json::from_str(&drained[0]).unwrap();
        assert_eq!(first["text"], json!("m5"));
    }

    #[tokio::test]
    async fn rest_channel_routes_through_hub() {
        let channel = Arc::new(RestChannel::new());
        let hub = Arc::new(crate::platform::ChannelHub::new(
            crate::router::SessionScope::PerChat,
            Arc::new(crate::router::InMemorySessionStore::new()),
            Arc::new(crate::identity::DefaultIdentityResolver),
        ));
        hub.mount(Arc::clone(&channel) as Arc<dyn PlatformAdapter>);

        let cancel = tokio_util::sync::CancellationToken::new();
        let mut handles = crate::platform::spawn_inbound_pumps(Arc::clone(&hub), cancel.clone());
        let mut routed = hub.routed().unwrap();

        channel
            .push(&json!({
                "channel": "rest",
                "chat_id": "ops-9",
                "user_id": "svc",
                "text": "hub'a git"
            }))
            .await
            .unwrap();

        let routed_msg = tokio::time::timeout(Duration::from_secs(2), routed.recv())
            .await
            .expect("REST mesajı hub'a ulaşmalı")
            .unwrap();
        assert_eq!(routed_msg.message.channel, "rest");
        assert_eq!(routed_msg.message.text, "hub'a git");

        hub.send(OutgoingMessage::new("rest", "ops-9", "yanıt kutuda"))
            .await
            .unwrap();
        let replies = channel.take_replies("ops-9");
        assert_eq!(replies.len(), 1);

        cancel.cancel();
        for handle in handles.drain(..) {
            handle.await.unwrap();
        }
    }
}
