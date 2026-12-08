//! Uçtan uca kanal turu: webhook → normalize → router → giden zarf → pump
//! → gönderici makbuzu. HTTP-çerçevesiz ve offline'dır.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::Arc;

use async_trait::async_trait;

use hermes_gateway::{
    ChannelAdapter, DeliveryOutcome, DeliveryReceipt, GatewayError, InboundSource, IncomingMessage,
    OutboundCommand, OutboundSender, OutgoingMessage, PushInboundSource, RoutingKey, SessionRouter,
    SessionScope, SessionStore, SimpleChannelAdapter, TelegramWebhook, WebhookReceiver,
    WebhookRequest, assemble_reply,
};
use tokio::sync::{mpsc, oneshot};

/// Kaydeden gönderici: makbuz kimliği metin uzunluğundan üretilir.
struct RecordingSender;

#[async_trait]
impl OutboundSender for RecordingSender {
    fn channel(&self) -> &str {
        "telegram"
    }

    async fn send(&self, message: OutgoingMessage) -> Result<DeliveryReceipt, GatewayError> {
        Ok(DeliveryReceipt {
            message_id: Some(format!("tg-{}", message.text.chars().count())),
            sent_at_ms: 0,
        })
    }
}

/// Mini session store (InMemorySessionStore'un test ikizi değil; bağımsız
/// sözleşme uygulaması olarak router'ın store-bağımsızlığını sınamak için).
#[derive(Default)]
struct HashMapStore {
    map: std::sync::Mutex<std::collections::HashMap<String, String>>,
}

#[async_trait]
impl SessionStore for HashMapStore {
    async fn load(&self, key: &RoutingKey) -> Result<Option<String>, GatewayError> {
        match self.map.lock() {
            Ok(map) => Ok(map.get(&key.to_string()).cloned()),
            Err(_) => Err(GatewayError::Storage("map mutex zehirlendi".into())),
        }
    }

    async fn save(
        &self,
        key: &RoutingKey,
        session_id: &str,
        _context: &hermes_gateway::RoutingContext,
    ) -> Result<(), GatewayError> {
        match self.map.lock() {
            Ok(mut map) => {
                map.insert(key.to_string(), session_id.to_owned());
                Ok(())
            }
            Err(_) => Err(GatewayError::Storage("map mutex zehirlendi".into())),
        }
    }
}

#[tokio::test]
async fn webhook_to_router_to_outbound_round_trip() {
    // 1) Gelen: Telegram webhook alıcısı PushInboundSource'a yazar.
    let source = Arc::new(PushInboundSource::new("telegram", 8));
    let receiver = TelegramWebhook::new(Arc::clone(&source), None);
    let webhook_body = serde_json::json!({
        "message": {
            "message_id": 12,
            "from": { "id": 42 },
            "chat": { "id": 42 },
            "text": "siparişim nerede?"
        }
    });
    let response = receiver
        .handle(WebhookRequest {
            method: "POST".into(),
            path: "/hooks/telegram".into(),
            headers: vec![],
            body: serde_json::to_vec(&webhook_body).unwrap(),
            query: None,
        })
        .await
        .unwrap();
    assert_eq!(response.status, 200);

    // 2) Yönlendirme: (telegram, 42) → yeni session.
    let router = SessionRouter::new(SessionScope::PerChat, Arc::new(HashMapStore::default()));
    let mut inbound_rx = source.subscribe().unwrap();
    let incoming: IncomingMessage = inbound_rx.recv().await.unwrap();
    let route = router.route(&incoming).await.unwrap();
    assert!(route.created);

    // 3) Giden: agent event deltası → metin → giden zarf → pump → makbuz.
    let reply_text = assemble_reply(&[
        hermes_agent::TurnEvent::TextDelta {
            delta: "kargo".into(),
        },
        hermes_agent::TurnEvent::TextDelta {
            delta: "ya verildi".into(),
        },
        hermes_agent::TurnEvent::TurnCompleted,
    ]);
    assert_eq!(reply_text, "kargoya verildi");

    let outgoing = OutgoingMessage::new("telegram", incoming.chat_id.clone(), reply_text)
        .with_reply_to(incoming.id.clone().unwrap_or_default());

    let adapter = SimpleChannelAdapter::new(RecordingSender, "telegram");
    let (tx, rx) = mpsc::channel(4);
    let pump = tokio::spawn(async move { adapter.start(rx).await });

    let (ack, ack_rx) = oneshot::channel();
    tx.send(OutboundCommand {
        message: outgoing,
        ack: Some(ack),
    })
    .await
    .unwrap();
    let delivered = match ack_rx.await.unwrap() {
        DeliveryOutcome::Delivered(receipt) => receipt,
        DeliveryOutcome::Failed(error) => panic!("gönderim başarısız: {error}"),
    };
    // "kargoya verildi" = 15 karakter.
    assert_eq!(delivered.message_id.as_deref(), Some("tg-15"));

    drop(tx);
    pump.await.unwrap();
    assert!(!route.session_id.is_empty());
}
