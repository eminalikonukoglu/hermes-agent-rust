//! WebSocket kanal altyapısı (PLAN §11 "WebSocket" girişi; çekirdek,
//! feature'sız).
//!
//! Üç katman:
//! * [`WsChannel`] — soyut WS bağlantı sözleşmesi (testlerde bellek-içi
//!   sahte uygulama, üretimde [`TungsteniteWs`]);
//! * [`TungsteniteWs`] — `tokio-tungstenite` (rustls) gerçek istemci;
//! * [`WebSocketChannel`] — genel zarf şemasıyla ([`crate::payload::generic`])
//!   çift yönlü JSON kanalı; [`crate::platform::PlatformAdapter`] olarak
//!   hub'a monte edilir.
//!
//! Zarf şeması generic webhook ile aynıdır (self-describing): gelen kare
//! `{"channel","chat_id","user_id","text",…}`, giden kare
//! [`crate::sender::webhook::GenericWebhookSender::build_body`] çıktısıdır.
//! WS'te HTTP gibi yanıt-zarfı olmadığından authz kanal düzeyinde değildir;
//! uç nokta erişimi ters proxy/oturum katmanının işidir (entegratör notu).

use std::sync::Arc;

use async_trait::async_trait;
use futures_util::{SinkExt, StreamExt};
use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;
use tracing::warn;

use crate::adapter::PushInboundSource;
use crate::error::GatewayError;
use crate::message::OutgoingMessage;
use crate::sender::webhook::GenericWebhookSender;
use crate::sender::{DeliveryReceipt, OutboundSender};
use crate::util::now_unix_ms;

/// Soyut WS bağlantı: metin kareleri alışverişi (dyn-compatible).
#[async_trait]
pub trait WsChannel: Send + Sync {
    /// Bir sonraki metin karesi; bağlantı kapandıysa `None`.
    ///
    /// # Hatalar
    /// Okuma/protokol hatası [`GatewayError::Network`].
    async fn recv(&self) -> Option<Result<String, GatewayError>>;

    /// Metin karesi gönderir.
    ///
    /// # Hatalar
    /// Yazma hatası [`GatewayError::Network`].
    async fn send(&self, text: &str) -> Result<(), GatewayError>;
}

/// [`tokio-tungstenite`] tabanlı gerçek bağlantı (wss/ws; rustls).
///
/// Yarım-yarıya split: gönderici/alıcı tokio `Mutex` altında tutulur —
/// `WsChannel` sözleşmesi `&self` bekler; eşzamanlılık tek okuyucu tek
/// yazıcı kalıbıdır (Discord gateway heartbeat + event pump'ı buna uyar).
pub struct TungsteniteWs {
    sink: Mutex<
        futures_util::stream::SplitSink<
            tokio_tungstenite::WebSocketStream<
                tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
            >,
            tokio_tungstenite::tungstenite::Message,
        >,
    >,
    stream: Mutex<
        futures_util::stream::SplitStream<
            tokio_tungstenite::WebSocketStream<
                tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
            >,
        >,
    >,
}

impl std::fmt::Debug for TungsteniteWs {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TungsteniteWs").finish_non_exhaustive()
    }
}

impl TungsteniteWs {
    /// `ws://`/`wss://` adresine bağlanır ve el sıkışmayı tamamlar.
    ///
    /// # Hatalar
    /// Bağlantı/el sıkışma hatası [`GatewayError::Network`].
    pub async fn connect(url: impl AsRef<str>) -> Result<Self, GatewayError> {
        let (stream, _response) = tokio_tungstenite::connect_async(url.as_ref())
            .await
            .map_err(|err| GatewayError::Network(format!("ws bağlantı hatası: {err}")))?;
        let (sink, stream) = stream.split();
        Ok(Self {
            sink: Mutex::new(sink),
            stream: Mutex::new(stream),
        })
    }

    async fn send_raw(
        &self,
        message: tokio_tungstenite::tungstenite::Message,
    ) -> Result<(), GatewayError> {
        let mut sink = self.sink.lock().await;
        sink.send(message)
            .await
            .map_err(|err| GatewayError::Network(format!("ws yazma hatası: {err}")))?;
        sink.flush()
            .await
            .map_err(|err| GatewayError::Network(format!("ws flush hatası: {err}")))
    }
}

#[async_trait]
impl WsChannel for TungsteniteWs {
    async fn recv(&self) -> Option<Result<String, GatewayError>> {
        loop {
            let frame = {
                let mut stream = self.stream.lock().await;
                futures_util::StreamExt::next(&mut *stream).await
            };
            match frame {
                None => return None,
                Some(Err(error)) => {
                    return Some(Err(GatewayError::Network(format!(
                        "ws okuma hatası: {error}"
                    ))));
                }
                Some(Ok(message)) => match message {
                    tokio_tungstenite::tungstenite::Message::Text(text) => {
                        return Some(Ok(text.to_string()));
                    }
                    // Ping'e Pong yanıtı (split sink; tungstenite otomatik
                    // yanıtlamaz). Diğer kontroller (Binary/Close/Pong)
                    // sessizce atlanır.
                    tokio_tungstenite::tungstenite::Message::Ping(payload) => {
                        if let Err(error) = self
                            .send_raw(tokio_tungstenite::tungstenite::Message::Pong(payload))
                            .await
                        {
                            return Some(Err(error));
                        }
                    }
                    tokio_tungstenite::tungstenite::Message::Close(_) => return None,
                    _ => {}
                },
            }
        }
    }

    async fn send(&self, text: &str) -> Result<(), GatewayError> {
        self.send_raw(tokio_tungstenite::tungstenite::Message::text(text))
            .await
    }
}

/// WebSocket kanalı: WS üzerinden genel zarf çift yönlü JSON.
///
/// Gelen kare normalize edilip kendi push arabelleğine yazılır; giden
/// mesajlar [`GenericWebhookSender::build_body`] zarfıyla kare olarak
/// gönderilir (receipt id'siz — WS'te tekil makbuz sözleşmesi yoktur).
pub struct WebSocketChannel {
    channel_name: String,
    conn: Arc<dyn WsChannel>,
    source: Arc<PushInboundSource>,
}

impl std::fmt::Debug for WebSocketChannel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WebSocketChannel")
            .field("channel", &self.channel_name)
            .finish()
    }
}

impl WebSocketChannel {
    /// Bağlantı + kanal adıyla kurar (arabellek 64; ADR 0002 bounded).
    #[must_use]
    pub fn new(conn: Arc<dyn WsChannel>, channel_name: impl Into<String>) -> Self {
        let name = channel_name.into();
        Self {
            channel_name: name.clone(),
            conn,
            source: Arc::new(PushInboundSource::new(name, 64)),
        }
    }

    /// WS okuma döngüsü: kareleri normalize edip arabelleğe yazar.
    ///
    /// Kare hatası `warn` + 100 ms backoff ile aşılır; bağlantı kapanışı
    /// ([`WsChannel::recv`] → `None`) temiz bitiş ([`Ok(())`]) sayılır.
    /// Sink kapandıysa (tüketici düştü) döngü de biter.
    pub async fn run(&self, cancel: CancellationToken) -> Result<(), GatewayError> {
        loop {
            let frame = tokio::select! {
                _ = cancel.cancelled() => return Ok(()),
                frame = self.conn.recv() => frame,
            };
            match frame {
                None => return Ok(()),
                Some(Err(error)) => {
                    warn!(channel = %self.channel_name, error = %error, "ws kare hatası");
                    tokio::select! {
                        _ = cancel.cancelled() => return Ok(()),
                        _ = tokio::time::sleep(std::time::Duration::from_millis(100)) => {}
                    }
                }
                Some(Ok(text)) => {
                    let parsed = serde_json::from_str::<serde_json::Value>(&text)
                        .map_err(GatewayError::Serde)
                        .and_then(|value| crate::payload::generic::parse(&value));
                    match parsed {
                        Ok(Some(message)) => {
                            if self.source.sender().send(message).await.is_err() {
                                return Ok(());
                            }
                        }
                        Ok(None) => {}
                        Err(error) => {
                            warn!(channel = %self.channel_name, error = %error, "ws zarfı normalize edilemedi");
                        }
                    }
                }
            }
        }
    }
}

#[async_trait]
impl crate::platform::PlatformAdapter for WebSocketChannel {
    fn channel(&self) -> &str {
        &self.channel_name
    }

    fn source(&self) -> Option<Arc<dyn crate::adapter::InboundSource>> {
        Some(self.source.clone())
    }

    fn sender(&self) -> Arc<dyn OutboundSender> {
        // WS gerçek transporttur: rate limit + delivery tracking sarmalı
        // platform adapter'larıyla aynıdır (default_bucket "ws").
        Arc::new(crate::reliable::ReliableOutboundSender::new(
            Arc::new(WsSender {
                channel_name: self.channel_name.clone(),
                conn: Arc::clone(&self.conn),
            }),
            crate::platform::default_bucket("ws"),
            crate::delivery::RetryPolicy::default(),
        ))
    }

    async fn run_inbound(&self, cancel: CancellationToken) -> Result<(), GatewayError> {
        self.run(cancel).await
    }
}

/// [`WebSocketChannel`]'ın giden yarısı: zarfı kare olarak yollar.
struct WsSender {
    channel_name: String,
    conn: Arc<dyn WsChannel>,
}

#[async_trait]
impl OutboundSender for WsSender {
    fn channel(&self) -> &str {
        &self.channel_name
    }

    async fn send(&self, message: OutgoingMessage) -> Result<DeliveryReceipt, GatewayError> {
        let body = GenericWebhookSender::build_body(&message);
        self.conn.send(&serde_json::to_string(&body)?).await?;
        Ok(DeliveryReceipt {
            message_id: None,
            sent_at_ms: now_unix_ms(),
        })
    }
}

// ---------------------------------------------------------------------------
// Test altyapısı: bellek-içi sahte WS bağlantısı (crate-içi kullanım).
// ---------------------------------------------------------------------------

#[cfg(test)]
#[derive(Debug)]
pub(crate) struct MockWsChannel {
    inbox: Mutex<tokio::sync::mpsc::Receiver<Option<Result<String, GatewayError>>>>,
    sent: Mutex<Option<tokio::sync::mpsc::Sender<String>>>,
}

#[cfg(test)]
#[derive(Debug)]
pub(crate) struct MockWsPeer {
    tx: tokio::sync::mpsc::Sender<Option<Result<String, GatewayError>>>,
    sent: Mutex<tokio::sync::mpsc::Receiver<String>>,
}

#[cfg(test)]
impl MockWsChannel {
    /// Sahte bağlantı + karşı uç (testler server rolünü peer üstlenir).
    pub(crate) fn pair() -> (Self, MockWsPeer) {
        let (frame_tx, frame_rx) =
            tokio::sync::mpsc::channel::<Option<Result<String, GatewayError>>>(16);
        let (sent_tx, sent_rx) = tokio::sync::mpsc::channel::<String>(16);
        (
            Self {
                inbox: Mutex::new(frame_rx),
                sent: Mutex::new(Some(sent_tx)),
            },
            MockWsPeer {
                tx: frame_tx,
                sent: Mutex::new(sent_rx),
            },
        )
    }
}

#[cfg(test)]
#[async_trait]
impl WsChannel for MockWsChannel {
    async fn recv(&self) -> Option<Result<String, GatewayError>> {
        let mut inbox = self.inbox.lock().await;
        // Receiver<Option<Result<..>>> → dış Some kabuğu soyulur; kanal
        // kapalıysa (None) da sonuç None kalır.
        inbox.recv().await.flatten()
    }

    async fn send(&self, text: &str) -> Result<(), GatewayError> {
        match self.sent.lock().await.as_ref() {
            Some(sender) => sender
                .send(text.to_owned())
                .await
                .map_err(|_| GatewayError::Network("sahte ws karşı ucu kapandı".into())),
            None => Err(GatewayError::Network("sahte ws karşı ucu kapandı".into())),
        }
    }
}

#[cfg(test)]
impl MockWsPeer {
    /// Client'a metin karesi iter.
    pub async fn push(&self, text: &str) {
        let _ = self.tx.send(Some(Ok(text.to_owned()))).await;
    }

    /// Client'a transport hatası iter.
    pub async fn push_error(&self, message: &str) {
        let _ = self
            .tx
            .send(Some(Err(GatewayError::Network(message.to_owned()))))
            .await;
    }

    /// Bağlantıyı kapatır (client recv → None).
    pub async fn close(&self) {
        let _ = self.tx.send(None).await;
    }

    /// Client'ın gönderdiği sıradaki kareyi bekler.
    pub async fn recv_sent(&self) -> Option<String> {
        let mut sent = self.sent.lock().await;
        sent.recv().await
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use crate::platform::{ChannelHub, PlatformAdapter};
    use crate::router::{InMemorySessionStore, SessionScope};
    use serde_json::json;
    use std::time::Duration;

    fn hub_with_ws(channel: Arc<WebSocketChannel>) -> Arc<crate::platform::ChannelHub> {
        let hub = Arc::new(ChannelHub::new(
            SessionScope::PerChat,
            Arc::new(InMemorySessionStore::new()),
            Arc::new(crate::identity::DefaultIdentityResolver),
        ));
        hub.mount(channel);
        hub
    }

    #[tokio::test]
    async fn ws_channel_round_trip_over_mock_connection() {
        let (conn, peer) = MockWsChannel::pair();
        let channel = WebSocketChannel::new(Arc::new(conn), "orbital");
        let hub = hub_with_ws(Arc::new(channel));

        let cancel = CancellationToken::new();
        let mut handles = crate::platform::spawn_inbound_pumps(Arc::clone(&hub), cancel.clone());
        let mut routed = hub.routed().unwrap();

        // Sunucu rolü: zarf karesi iter.
        peer.push(
            &json!({
                "channel": "orbital",
                "chat_id": "c1",
                "user_id": "u1",
                "text": "ws selam",
                "id": "k1"
            })
            .to_string(),
        )
        .await;

        let routed_msg = tokio::time::timeout(Duration::from_secs(2), routed.recv())
            .await
            .expect("kare hub'a ulaşmalı")
            .unwrap();
        assert_eq!(routed_msg.message.text, "ws selam");
        assert_eq!(routed_msg.message.channel, "orbital");
        assert_eq!(routed_msg.message.id.as_deref(), Some("k1"));

        // Giden: hub send → WS kare.
        hub.send(OutgoingMessage::new("orbital", "c1", "yanıt"))
            .await
            .unwrap();
        let sent = tokio::time::timeout(Duration::from_secs(2), peer.recv_sent())
            .await
            .expect("giden kare beklenmeli")
            .unwrap();
        let sent_value: serde_json::Value = serde_json::from_str(&sent).unwrap();
        assert_eq!(sent_value["channel"], json!("orbital"));
        assert_eq!(sent_value["chat_id"], json!("c1"));
        assert_eq!(sent_value["text"], json!("yanıt"));

        cancel.cancel();
        for handle in handles.drain(..) {
            handle.await.unwrap();
        }
    }

    #[tokio::test]
    async fn ws_channel_survives_frame_errors_and_close_ends_cleanly() {
        let (conn, peer) = MockWsChannel::pair();
        let channel = WebSocketChannel::new(Arc::new(conn), "mockws");
        let source = channel.source().unwrap();
        let mut subscription = source.subscribe().unwrap();

        let cancel = CancellationToken::new();
        let run = tokio::spawn({
            let cancel = cancel.clone();
            async move { channel.run_inbound(cancel).await }
        });

        peer.push_error("bozuk bağlantı").await;
        // Hatadan sonra gelen sağlam kare işlenir.
        peer.push(&json!({ "chat_id": "c", "user_id": "u", "text": "ikinci deneme" }).to_string())
            .await;
        let message = tokio::time::timeout(Duration::from_secs(2), subscription.recv())
            .await
            .expect("sağlam kare işlenmeli")
            .unwrap();
        assert_eq!(message.text, "ikinci deneme");

        peer.close().await;
        let result = tokio::time::timeout(Duration::from_secs(2), run)
            .await
            .expect("döngü kapanışta bitmeli")
            .unwrap();
        assert!(result.is_ok(), "kapanış temiz sayılır");
    }

    #[tokio::test]
    async fn tungstenite_client_talks_to_loopback_fake_server() {
        use futures_util::{SinkExt, StreamExt};

        // Loopback (127.0.0.1) sahte sunucu: gerçek ağ erişimi YOK.
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (tcp, _) = listener.accept().await.unwrap();
            let mut ws = tokio_tungstenite::accept_async(tcp).await.unwrap();
            // 1) Sunucu client'a zarf karesi gönderir.
            ws.send(
                json!({
                    "channel": "loopback",
                    "chat_id": "c9",
                    "user_id": "u9",
                    "text": "loopback selam"
                })
                .to_string()
                .into(),
            )
            .await
            .unwrap();
            // 2) Client'tan gelen giden kareyi doğrular.
            let reply = tokio::time::timeout(Duration::from_secs(5), ws.next())
                .await
                .expect("client yanıtı beklenmeli")
                .unwrap()
                .unwrap();
            let text = reply.into_text().unwrap();
            let value: serde_json::Value = serde_json::from_str(&text).unwrap();
            assert_eq!(value["text"], json!("ws yanıtı"));
            assert_eq!(value["chat_id"], json!("c9"));
        });

        let conn = TungsteniteWs::connect(format!("ws://{addr}/socket"))
            .await
            .unwrap();
        let channel = Arc::new(WebSocketChannel::new(Arc::new(conn), "loopback"));
        let hub = hub_with_ws(Arc::clone(&channel));

        let cancel = CancellationToken::new();
        let mut handles = crate::platform::spawn_inbound_pumps(Arc::clone(&hub), cancel.clone());
        let mut routed = hub.routed().unwrap();

        let message = tokio::time::timeout(Duration::from_secs(5), routed.recv())
            .await
            .expect("loopback karesi hub'a ulaşmalı")
            .unwrap();
        assert_eq!(message.message.text, "loopback selam");
        assert_eq!(message.message.chat_id, "c9");

        hub.send(OutgoingMessage::new("loopback", "c9", "ws yanıtı"))
            .await
            .unwrap();

        tokio::time::timeout(Duration::from_secs(5), server)
            .await
            .expect("sunucu görevi bitmeli")
            .unwrap();

        cancel.cancel();
        for handle in handles.drain(..) {
            handle.await.unwrap();
        }
    }
}
