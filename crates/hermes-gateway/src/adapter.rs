//! Kanal adaptörü sözleşmeleri: outbound pump ve inbound kaynaklar.
//!
//! PLAN §11 "Bütün kanallar aynı Agent Engine'e bağlanır": adapter iki
//! yönlü bir köprüdür —
//! * Giden: [`ChannelAdapter::start`] bir komut kuyruğunu tüketir
//!   ([`OutboundCommand`]) ve her mesajı [`crate::sender::OutboundSender`]
//!   üzerinden platforma iletir.
//! * Gelen: [`InboundSource`] çekim (`poll`) veya itim (`subscribe`) tabanlı
//!   olabilir; [`poll_pump`] çekim kaynaklarını tek kanala akıtır.
//!
//! Sorumluluk ayrımı: transport hataları adapter'da panic'e çevrilmez; sonuç
//! [`DeliveryOutcome`] olarak `ack`'e raporlanır, retry
//! [`crate::reliable::ReliableOutboundSender`]/[`crate::delivery`] işidir.

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use tokio::sync::{mpsc, oneshot};
use tokio_util::sync::CancellationToken;
use tracing::warn;

use crate::error::GatewayError;
use crate::message::{IncomingMessage, OutgoingMessage};
use crate::sender::{DeliveryReceipt, OutboundSender};

/// Outbound kuyruğundaki tek komut.
#[derive(Debug)]
pub struct OutboundCommand {
    /// Gönderilecek mesaj.
    pub message: OutgoingMessage,
    /// İsteğe bağlı sonuç kanalı; pump teslim sonucunu buraya yazar.
    pub ack: Option<oneshot::Sender<DeliveryOutcome>>,
}

/// Tek gönderimin sonucu.
#[derive(Debug)]
pub enum DeliveryOutcome {
    /// Teslim edildi.
    Delivered(DeliveryReceipt),
    /// Başarısız — hatanın `GatewayError` halinde taşınır.
    Failed(GatewayError),
}

/// Giden yönün tek seferlik doğrudan yüzeyi.
#[async_trait]
pub trait ChannelAdapter: Send + Sync {
    /// Kanal adı (`"telegram"`, …).
    fn name(&self) -> &str;

    /// Tek seferlik doğrudan gönderim.
    ///
    /// # Hatalar
    /// [`GatewayError::Http`]/`RateLimited`/`Network` (bkz. [`OutboundSender::send`]).
    async fn send_message(&self, message: OutgoingMessage)
    -> Result<DeliveryReceipt, GatewayError>;

    /// Outbound pump: `outbound` kuyruğu kapanana dek komutları tüketir ve
    /// gönderir. Bu metod döndüğünde pump biter (çalıştırmak
    /// `tokio::spawn(adapter.start(rx))` kalıbıyla çağıranın işidir).
    async fn start(&self, outbound: mpsc::Receiver<OutboundCommand>);
}

/// [`Arc`] sarmalısı: herhangi bir [`OutboundSender`] uygulamasını paylaşımlı
/// hale getirir (adapter'lar `Arc<dyn OutboundSender>` veya `Arc<Concrete>`
/// kabul eder; blanket impl bunları tek imzada birleştirir). Sözleşmenin
/// sahibi [`crate::sender::OutboundSender`]'dır (tek tanım; adapter yalnızca
/// tüketir).
#[async_trait]
impl<S> OutboundSender for Arc<S>
where
    S: OutboundSender + Send + Sync + ?Sized,
{
    fn channel(&self) -> &str {
        (**self).channel()
    }

    async fn send(&self, message: OutgoingMessage) -> Result<DeliveryReceipt, GatewayError> {
        (**self).send(message).await
    }
}

/// Pump döngüsü: kuyruk kapanana dek komutları çeker ve yollar.
///
/// Gönderim hatası pump'ı durdurmaz (kanal başına uzun ömürlü akış); hata
/// `warn` loglanır ve varsa `ack`'e raporlanır. `ack` alıcısı düşmüşse
/// sonuç kaybolur — ack opsiyoneldir, atla.
pub async fn outbound_pump(
    sender: &dyn OutboundSender,
    mut outbound: mpsc::Receiver<OutboundCommand>,
) {
    while let Some(command) = outbound.recv().await {
        let outcome = match sender.send(command.message).await {
            Ok(receipt) => DeliveryOutcome::Delivered(receipt),
            Err(error) => {
                warn!(channel = %sender.channel(), error = %error, "outbound gönderim başarısız");
                DeliveryOutcome::Failed(error)
            }
        };
        if let Some(ack) = command.ack
            && let Err(pending) = ack.send(outcome)
        {
            // Alıcı yok — logla ve devam et (best effort).
            match pending {
                DeliveryOutcome::Delivered(receipt) => {
                    warn!(channel = %sender.channel(), "ack alıcısı yok; makbuz düştü: {receipt:?}");
                }
                DeliveryOutcome::Failed(error) => {
                    warn!(channel = %sender.channel(), "ack alıcısı yok; hata düştü: {error}");
                }
            }
        }
    }
}

/// [`OutboundSender`]'ı [`ChannelAdapter`] yüzeyine saran basit adapter.
#[derive(Debug)]
pub struct SimpleChannelAdapter<S> {
    sender: S,
    name: String,
}

impl<S: OutboundSender> SimpleChannelAdapter<S> {
    /// Sender + kanal adı.
    #[must_use]
    pub fn new(sender: S, name: impl Into<String>) -> Self {
        Self {
            sender,
            name: name.into(),
        }
    }
}

#[async_trait]
impl<S: OutboundSender> ChannelAdapter for SimpleChannelAdapter<S> {
    fn name(&self) -> &str {
        &self.name
    }

    async fn send_message(
        &self,
        message: OutgoingMessage,
    ) -> Result<DeliveryReceipt, GatewayError> {
        self.sender.send(message).await
    }

    async fn start(&self, outbound: mpsc::Receiver<OutboundCommand>) {
        outbound_pump(&self.sender, outbound).await;
    }
}

/// Gelen yönün kaynak sözleşmesi (çekim veya itim).
///
/// `poll` uzun çalışan tek seferlik yoklamadır: sıradaki mesaj ya da
/// `Ok(None)` (kuyruk boş; yeniden çağrılabilir). İtim kaynakları
/// [`InboundSource::subscribe`] ile alıcıyı **bir kez** verir.
#[async_trait]
pub trait InboundSource: Send + Sync {
    /// Kaynağın kanal adı.
    fn channel(&self) -> &str;

    /// Çekim: sıradaki mesaj; kuyruk boşsa `Ok(None)`.
    ///
    /// İtim-tabanlı kaynaklar için varsayılan uygulanmaz (her çağrı `None`).
    async fn poll(&self) -> Result<Option<IncomingMessage>, GatewayError> {
        let _ = self;
        Ok(None)
    }

    /// İtim: gelen kuyruğun alıcısı; yalnızca ilk çağrı `Some` döndürür.
    /// Çekim-tabanlı kaynaklar `None` döner.
    fn subscribe(&self) -> Option<mpsc::Receiver<IncomingMessage>> {
        let _ = self;
        None
    }
}

/// İtim-tabanlı kaynak için hazır uygulama: üretici `sender()`'a yazar,
/// tüketici `subscribe` ile alıcıyı bir kez alır.
#[derive(Debug)]
pub struct PushInboundSource {
    channel: String,
    tx: mpsc::Sender<IncomingMessage>,
    rx: Mutex<Option<mpsc::Receiver<IncomingMessage>>>,
}

impl PushInboundSource {
    /// Kapasiteli çift kurar (ADR 0002 backpressure: bounded kanal).
    #[must_use]
    pub fn new(channel: impl Into<String>, capacity: usize) -> Self {
        let (tx, rx) = mpsc::channel(capacity.max(1));
        Self {
            channel: channel.into(),
            tx,
            rx: Mutex::new(Some(rx)),
        }
    }

    /// Üretici tarafı (webhook alıcıları bununla yazar).
    #[must_use]
    pub fn sender(&self) -> mpsc::Sender<IncomingMessage> {
        self.tx.clone()
    }
}

#[async_trait]
impl InboundSource for PushInboundSource {
    fn channel(&self) -> &str {
        &self.channel
    }

    fn subscribe(&self) -> Option<mpsc::Receiver<IncomingMessage>> {
        match self.rx.lock() {
            Ok(mut guard) => guard.take(),
            Err(_) => {
                warn!("PushInboundSource mutex zehirlendi; abonelik verilemedi");
                None
            }
        }
    }
}

/// Çekim-tabanlı kaynağı periyodik yoklayıp tek kanala akan pompa.
///
/// * `cancel` sinyali ya da `tx` kapanışı pompayı sonlandırır.
/// * Yoklama hatası `warn` ile loglanır ve döngü devam eder (channel
///   adapter'ı tek hata sonrası ölmemeli).
pub async fn poll_pump(
    source: Arc<dyn InboundSource>,
    tx: mpsc::Sender<IncomingMessage>,
    interval: std::time::Duration,
    cancel: CancellationToken,
) {
    let mut ticker = tokio::time::interval(interval);
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            _ = cancel.cancelled() => break,
            _ = ticker.tick() => {
                match source.poll().await {
                    Ok(Some(message)) => {
                        if tx.send(message).await.is_err() {
                            break;
                        }
                    }
                    Ok(None) => {}
                    Err(error) => {
                        warn!(channel = %source.channel(), error = %error, "inbound yoklama hatası");
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    /// Test göndericisi: aldığı metinleri kaydeder, istenirse hata döner.
    pub(crate) struct RecordingSender {
        pub channel_name: String,
        pub fail_times: std::sync::Mutex<usize>,
        pub sent: std::sync::Mutex<Vec<String>>,
    }

    impl RecordingSender {
        pub(crate) fn new(channel_name: &str) -> Self {
            Self {
                channel_name: channel_name.to_owned(),
                fail_times: std::sync::Mutex::new(0),
                sent: std::sync::Mutex::new(Vec::new()),
            }
        }
    }

    #[async_trait]
    impl OutboundSender for RecordingSender {
        fn channel(&self) -> &str {
            &self.channel_name
        }

        async fn send(&self, message: OutgoingMessage) -> Result<DeliveryReceipt, GatewayError> {
            let mut fail_guard = match self.fail_times.lock() {
                Ok(guard) => guard,
                Err(_) => return Err(GatewayError::Other("fail_times mutex zehirlendi".into())),
            };
            if *fail_guard > 0 {
                *fail_guard -= 1;
                drop(fail_guard);
                return Err(GatewayError::Http {
                    status: 503,
                    message: "down".into(),
                });
            }
            drop(fail_guard);

            match self.sent.lock() {
                Ok(mut guard) => guard.push(message.text),
                Err(_) => warn!("sent mutex zehirlendi"),
            }
            Ok(DeliveryReceipt {
                message_id: Some("r1".into()),
                sent_at_ms: 0,
            })
        }
    }

    #[tokio::test]
    async fn pump_drains_commands_and_reports_outcomes() {
        let sender = Arc::new(RecordingSender::new("telegram"));
        let adapter = SimpleChannelAdapter::new(sender.clone(), "tg");
        let (tx, rx) = mpsc::channel(4);
        let task = tokio::spawn(async move { adapter.start(rx).await });

        let (ack_tx, ack_rx) = oneshot::channel();
        tx.send(OutboundCommand {
            message: OutgoingMessage::new("telegram", "c", "merhaba"),
            ack: Some(ack_tx),
        })
        .await
        .unwrap();

        let outcome = ack_rx.await.unwrap();
        assert!(matches!(outcome, DeliveryOutcome::Delivered(_)));

        drop(tx);
        task.await.unwrap();
        assert_eq!(*sender.sent.lock().unwrap(), vec!["merhaba".to_owned()]);
    }

    #[tokio::test]
    async fn pump_survives_send_errors_and_reports_failure() {
        let sender = Arc::new(RecordingSender::new("slack"));
        *sender.fail_times.lock().unwrap() = 1;
        let adapter = SimpleChannelAdapter::new(sender.clone(), "slack");
        let (tx, rx) = mpsc::channel(4);
        let task = tokio::spawn(async move { adapter.start(rx).await });

        let (ack1, ack1_rx) = oneshot::channel();
        tx.send(OutboundCommand {
            message: OutgoingMessage::new("slack", "c", "bir"),
            ack: Some(ack1),
        })
        .await
        .unwrap();
        let (ack2, ack2_rx) = oneshot::channel();
        tx.send(OutboundCommand {
            message: OutgoingMessage::new("slack", "c", "iki"),
            ack: Some(ack2),
        })
        .await
        .unwrap();

        assert!(matches!(ack1_rx.await.unwrap(), DeliveryOutcome::Failed(_)));
        assert!(matches!(
            ack2_rx.await.unwrap(),
            DeliveryOutcome::Delivered(_)
        ));

        drop(tx);
        task.await.unwrap();
        assert_eq!(*sender.sent.lock().unwrap(), vec!["iki".to_owned()]);
    }

    #[tokio::test]
    async fn push_source_hands_receiver_once() {
        let source = Arc::new(PushInboundSource::new("webhook", 4));
        let sender = source.sender();
        sender
            .send(IncomingMessage::new("webhook", "c", "u", "selam"))
            .await
            .unwrap();

        let mut rx = source.subscribe().expect("ilk abonelik");
        let first = rx.recv().await.unwrap();
        assert_eq!(first.text, "selam");
        assert!(source.subscribe().is_none(), "ikinci abonelik yok");
        assert_eq!(source.channel(), "webhook");
    }

    struct FixedPollSource {
        pending: Mutex<Vec<IncomingMessage>>,
    }

    #[async_trait]
    impl InboundSource for FixedPollSource {
        fn channel(&self) -> &str {
            "poll"
        }
        async fn poll(&self) -> Result<Option<IncomingMessage>, GatewayError> {
            let popped = match self.pending.lock() {
                Ok(mut guard) => guard.pop(),
                Err(_) => None,
            };
            Ok(popped)
        }
    }

    #[tokio::test]
    async fn poll_pump_forwards_and_stops_on_cancel() {
        let source = Arc::new(FixedPollSource {
            pending: Mutex::new(vec![
                IncomingMessage::new("poll", "c", "u", "bir"),
                IncomingMessage::new("poll", "c", "u", "iki"),
            ]),
        });
        let (tx, mut rx) = mpsc::channel(4);
        let cancel = CancellationToken::new();
        let pump = tokio::spawn(poll_pump(
            source,
            tx,
            std::time::Duration::from_millis(10),
            cancel.clone(),
        ));

        let mut got = Vec::new();
        while got.len() < 2 {
            if let Some(message) =
                tokio::time::timeout(std::time::Duration::from_secs(2), rx.recv())
                    .await
                    .expect("pompa mesaj üretmeli")
            {
                got.push(message.text);
            }
        }
        assert_eq!(got, vec!["iki".to_owned(), "bir".to_owned()]);

        cancel.cancel();
        pump.await.unwrap();
    }
}
