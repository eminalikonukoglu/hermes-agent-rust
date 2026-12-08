//! Ortak platform adapter iskeleti (PLAN §11).
//!
//! # Boşluk analizi (2026-12-07, phase2 → phase3 geçişi)
//!
//! `docs/10-adapters.md` browser/terminal/sandbox ailelerini sabitler; kanal
//! adapter'larının sözleşmesi PLAN §11'dedir ("Gateway'in görevleri"). phase2
//! sonunda mevcut parçalar ve kampanyayla kapatılan boşluklar:
//!
//! * **Normalizasyon** — `payload::{telegram,discord,slack,matrix,whatsapp,generic}`
//!   mevcuttu (phase2); adapter iskeleti bunları merkezî kullanır.
//! * **Session routing** — `router::SessionRouter` mevcuttu; hub'a bağlandı.
//! * **Kimlik çözümleme** — yoktu; [`crate::identity`] eklendi (payload-özik
//!   görünen ad + sohbet türü + kurallı anahtar + erişim politikası).
//! * **Ortak adapter yüzeyi** — yoktu; [`PlatformAdapter`] + [`ChannelHub`]
//!   eklendi. Her platform tek [`PlatformAdapter`] nesnesiyle (alıcı +
//!   kaynak + gönderici) hub'a monte edilir.
//! * **Telegram** — webhook alıcısı ve `sendMessage` göndericisi mevcuttu;
//!   **long-poll `getUpdates` kaynağı ve adapter** bu kampanyada geldi.
//! * **Discord** — webhook göndericisi mevcuttu; **Gateway (WS) istemcisi ve
//!   bot-token göndericisi** geldi. Etkileşim (interactions) ucu + Ed25519
//!   imza doğrulaması hâlâ açık (bkz. "Kalan boşluklar").
//! * **Slack** — incoming-webhook göndericisi mevcuttu; **Events API
//!   webhook alıcısı (url_verification + X-Slack-Signature) ve Web API
//!   `chat.postMessage` göndericisi** geldi.
//! * **Matrix** — yalnız payload parser vardı; **`/sync` long-poll istemcisi
//!   ve `send/m.room.message` göndericisi** geldi.
//! * **WhatsApp Cloud API** — yalnız payload parser vardı; **hub
//!   doğrulaması (GET), `X-Hub-Signature-256` imza denetimi ve `messages`
//!   göndericisi** geldi.
//! * **Çekirdek kanallar** — Webhook (generic + HMAC) mevcuttu; **REST kanalı
//!   ve WebSocket kanalı** (`crate::rest`, `crate::ws`) feature'sız geldi.
//! * **Rate limit + retry** — bileşenler (`rate_limit`, `reliable`, `delivery`)
//!   mevcuttu ama adapter'lara **bağlı değildi**; şimdi her adapter giden
//!   ucunu [`crate::reliable::ReliableOutboundSender`] ile kurar ve
//!   [`default_bucket`] platform-özik varsayılanları verir.
//! * **SDK yok ilkesi** — platform istemcileri elle `reqwest`/`serde` ile
//!   yazılır; tek harici transport bağımlılığı WebSocket için
//!   `tokio-tungstenite`'tır (crate-local pin; `ws.rs`).
//!
//! # Kalan boşluklar (sonraki kampanyalar)
//!
//! * Platform medya indirme (dosya-id sözde-adreslerinin gerçeklere
//!   çevrilmesi).
//! * Slack `users.info` / Matrix profile lookup ile görünen ad zenginleştirme.
//! * Email adapter'ına TLS/STARTTLS + AUTH (feature `email` düz-TCP iskeletle
//!   Phase 4/J'de geldi; şifreli transport sonraki kampanya).
//!
//! Phase 4/J'de kapananlar: Discord interactions + Ed25519 doğrulaması
//! (interactions.rs), idempotency anahtarları (dedupe.rs +
//! `OutgoingMessage::idempotency_key` + ReliableOutboundSender makbuz
//! önbelleği).
//!
//! # Iskelet sözleşmesi
//!
//! ```text
//! PlatformAdapter (kanal birimi)
//!   ├─ webhook()   → Option<&dyn WebhookReceiver>   (push platformlar)
//!   ├─ source()    → Option<Arc<dyn InboundSource>> (pull/push arabelleği)
//!   └─ sender()    → Arc<dyn OutboundSender>        (reliable sarmalı)
//!        │
//! ChannelHub: kimlik → politika → router → RoutedMessage kanalı
//! ```
//!
//! Platform adapter'ları feature-gated'tir (`telegram`, `discord`, `slack`,
//! `matrix`, `whatsapp`); çekirdek kanallar (webhook/REST/WS) feature'sızdır.
//! Varsayılan feature seti tüm platformları içerir.
//!
//! Pump'lar (bkz. [`spawn_inbound_pumps`]) serbest fonksiyondur; `tokio::spawn`
//! kararı çağıranındır (crate'in mevcut pompa geleneği).

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, RwLock};

use async_trait::async_trait;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use tracing::warn;

use crate::adapter::InboundSource;
use crate::dedupe::{MessageDeduper, inbound_key};
use crate::error::GatewayError;
use crate::identity::{AccessPolicy, IdentityResolver, ResolvedIdentity};
use crate::inbound::WebhookReceiver;
use crate::inbound::WebhookRequest;
use crate::inbound::WebhookResponse;
use crate::message::{IncomingMessage, OutgoingMessage};
use crate::rate_limit::TokenBucket;
use crate::router::{SessionRouter, SessionScope, SessionStore};
use crate::sender::{DeliveryReceipt, OutboundSender};

/// Platform adapter sözleşmesi: tek kanalın tüm uçları.
///
/// Push-tabanlı platformlar (Telegram webhook, Slack Events, WhatsApp)
/// [`PlatformAdapter::webhook`] verir; çekim-tabanlı akışlar (Telegram
/// long-poll, Matrix `/sync`, Discord Gateway) [`PlatformAdapter::run_inbound`]
/// döngüsüyle adapter'ın kendi push arabelleğine ([`PushInboundSource`])
/// yazar. Her adapter'ın giden ucu [`crate::reliable::ReliableOutboundSender`]
/// ile sarılmıştır (rate limit + delivery tracking bağlantısı adapter
/// kurulumundadır).
#[async_trait]
pub trait PlatformAdapter: Send + Sync {
    /// Kanal adı (`"telegram"`, …).
    fn channel(&self) -> &str;

    /// Push-tabanlı webhook alıcısı; yoksa `None`.
    fn webhook(&self) -> Option<&dyn WebhookReceiver> {
        None
    }

    /// Gelen arabelleği (push alıcıları bunu doldurur); yoksa `None`.
    fn source(&self) -> Option<Arc<dyn InboundSource>> {
        None
    }

    /// Giden gönderici — rate limit + retry sarmalı.
    fn sender(&self) -> Arc<dyn OutboundSender>;

    /// Uzun ömürlü gelen-fetch döngüsü (long-poll/sync/WS).
    ///
    /// Push-yalnız platformlarda varsayılan uygulama anında döner. Döngü
    /// `cancel` sinyaliyle temiz biter ([`Ok(())`]); transport hataları
    /// içerde `warn` + backoff ile aşılır — tek hata kanalı öldürmez.
    async fn run_inbound(&self, cancel: CancellationToken) -> Result<(), GatewayError> {
        let _ = (self, cancel);
        Ok(())
    }
}

/// Hub'dan agent engine'e akıtılan yönlendirilmiş gelen.
#[derive(Debug, Clone)]
pub struct RoutedMessage {
    /// Session yönlendirmesinin sonucu.
    pub session_id: String,
    /// Çözümlenmiş kimlik.
    pub identity: ResolvedIdentity,
    /// Normalize edilmiş mesaj.
    pub message: IncomingMessage,
    /// Bu çağrıda session yeni açıldıysa `true`.
    pub created: bool,
}

/// Kanal hub'ı: adapter'ları toplar, gelen akışı kimlik + politika + router
/// zincirinden geçirir, gideni kanalına göre dağıtır.
///
/// "Bütün kanallar aynı Agent Engine'e bağlanır" (PLAN §11): hub'ın
/// [`ChannelHub::routed`] alıcısını tüketen bileşen agent loop'unun kendisidir
/// (runtime katmanı); hub platform farkını burada yutar.
pub struct ChannelHub {
    router: SessionRouter,
    identity: Arc<dyn IdentityResolver>,
    policy: AccessPolicy,
    mounted: RwLock<BTreeMap<String, Arc<dyn PlatformAdapter>>>,
    routed_tx: mpsc::Sender<RoutedMessage>,
    routed_rx: Mutex<Option<mpsc::Receiver<RoutedMessage>>>,
    /// Gelen tekrar-koruma defteri (Phase 4/J; opt-in). `None` davranışı
    /// değiştirmez — mevcut kurulumlarda dedupe kapalı gelir.
    dedupe: Option<Arc<MessageDeduper>>,
}

impl std::fmt::Debug for ChannelHub {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let channels = self.channels().join(",");
        f.debug_struct("ChannelHub")
            .field("channels", &channels)
            .field("policy", &self.policy)
            .finish()
    }
}

impl ChannelHub {
    /// Yeni hub: session kapsamı + store + kimlik çözümleyici.
    #[must_use]
    pub fn new(
        scope: SessionScope,
        store: Arc<dyn SessionStore>,
        identity: Arc<dyn IdentityResolver>,
    ) -> Self {
        // Bounded kanal (ADR 0002 backpressure): agent yavaşsa pompa bekler.
        let (routed_tx, routed_rx) = mpsc::channel(64);
        Self {
            router: SessionRouter::new(scope, store),
            identity,
            policy: AccessPolicy::AllowAll,
            mounted: RwLock::new(BTreeMap::new()),
            routed_tx,
            routed_rx: Mutex::new(Some(routed_rx)),
            dedupe: None,
        }
    }

    /// Erişim politikasını ayarlayan builder zinciri.
    #[must_use]
    pub fn with_policy(mut self, policy: AccessPolicy) -> Self {
        self.policy = policy;
        self
    }

    /// Gelen tekrar-korumayı takan builder (Phase 4/J, opt-in).
    ///
    /// At-least-once teslim kanallarında (webhook/long-poll/poll) platformun
    /// aynı mesajı ikinci kez itmesi beklenir; defter bunları sessizce
    /// düşürür. Kontrol **erişim politikasından sonra** çalışır: kimliği
    /// doğrulanmamış trafiğin defteri doldurup meşru tekrar algısını
    /// (kapasite/TTL eviction) bozması engellenir.
    #[must_use]
    pub fn with_dedupe(mut self, deduper: Arc<MessageDeduper>) -> Self {
        self.dedupe = Some(deduper);
        self
    }

    /// Adapter monteler (aynı kanal adını ezer).
    pub fn mount(&self, adapter: Arc<dyn PlatformAdapter>) {
        if let Ok(mut mounted) = self.mounted.write() {
            mounted.insert(adapter.channel().to_owned(), adapter);
        } else {
            tracing::error!("hub mount kilidi zehirlendi");
        }
    }

    /// Monteli kanal adları (alfabetik).
    #[must_use]
    pub fn channels(&self) -> Vec<String> {
        match self.mounted.read() {
            Ok(mounted) => mounted.keys().cloned().collect(),
            Err(_) => Vec::new(),
        }
    }

    /// Kanal adapter'ı.
    #[must_use]
    pub fn adapter(&self, channel: &str) -> Option<Arc<dyn PlatformAdapter>> {
        self.mounted
            .read()
            .ok()
            .and_then(|mounted| mounted.get(channel).cloned())
    }

    /// Agent engine'e akan tek alıcı; yalnız ilk çağrı `Some` döner.
    #[must_use]
    pub fn routed(&self) -> Option<mpsc::Receiver<RoutedMessage>> {
        match self.routed_rx.lock() {
            Ok(mut guard) => guard.take(),
            Err(_) => {
                warn!("hub routed mutex zehirlendi");
                None
            }
        }
    }

    /// Gelen mesajı kimlik + politika + tekrar-koruma + router zincirinden
    /// geçirir.
    ///
    /// Politika reddi sessizdir (`Ok(None)` + `warn` log; platforma hata
    /// dönmez — saldırgana keşif yüzeyi vermemek için).
    ///
    /// Dedupe (opt-in, [`ChannelHub::with_dedupe`]): politikayı geçen
    /// mesajın tekrar-anahtarı defterde zaten varsa sessiz `Ok(None)`
    /// (debug log) — engine'e ikinci kez akmaz.
    ///
    /// # Hatalar
    /// Router store hataları [`GatewayError::Storage`]; kuyruk alıcısı
    /// düşmüşse [`GatewayError::Other`] (engine kapanmış).
    pub async fn handle_incoming(
        &self,
        incoming: IncomingMessage,
    ) -> Result<Option<RoutedMessage>, GatewayError> {
        let identity = self.identity.resolve(&incoming);
        if !self.policy.allows(&identity.canonical_user) {
            warn!(
                channel = %incoming.channel,
                user = %identity.canonical_user,
                "erişim politikası reddetti; mesaj düşürüldü"
            );
            return Ok(None);
        }
        if let Some(dedupe) = &self.dedupe
            && !dedupe.observe(&inbound_key(&incoming), crate::util::now_unix_ms())
        {
            tracing::debug!(
                channel = %incoming.channel,
                "tekrar gelen mesaj dedupe ile düşürüldü"
            );
            return Ok(None);
        }
        let route = self.router.route(&incoming).await?;
        let routed = RoutedMessage {
            session_id: route.session_id,
            identity,
            message: incoming,
            created: route.created,
        };
        self.routed_tx
            .send(routed.clone())
            .await
            .map_err(|_| GatewayError::Other("routed kanal alıcısı kapandı".into()))?;
        Ok(Some(routed))
    }

    /// Webhook isteğini monteli push adapter'lara dağıtır (yol eşlemesi
    /// `WebhookReceiver::route` üzerinden; eşleşme yoksa 404).
    #[must_use]
    pub async fn dispatch_webhook(&self, request: WebhookRequest) -> WebhookResponse {
        // Kilidi sahiplenen değerle çöz: eşleşen kanal adı (String), sonra
        // guard düşürüldükten sonra adapter yeniden alınır — `&dyn
        // WebhookReceiver` borç ömrü kilidi aşamaz.
        let matched = self.mounted.read().ok().and_then(|mounted| {
            mounted.values().find_map(|adapter| {
                let webhook = adapter.webhook()?;
                (webhook.route() == request.path).then(|| adapter.channel().to_owned())
            })
        });
        let Some(channel) = matched else {
            return WebhookResponse::not_found();
        };
        let adapter = self.adapter(&channel);
        let Some(webhook) = adapter.as_deref().and_then(|a| a.webhook()) else {
            return WebhookResponse::not_found();
        };
        match webhook.handle(request).await {
            Ok(response) => response,
            Err(error) => WebhookResponse::server_error(error),
        }
    }

    /// Giden mesajı kanalındaki adapter'ın göndericisiyle yollar.
    ///
    /// # Hatalar
    /// Kanal montesiz ise [`GatewayError::ChannelNotFound`]; gönderim hataları
    /// gönderici sınıflandırmasından gelir (HTTP/429/network).
    pub async fn send(&self, outgoing: OutgoingMessage) -> Result<DeliveryReceipt, GatewayError> {
        let adapter = self
            .adapter(&outgoing.channel)
            .ok_or_else(|| GatewayError::ChannelNotFound(outgoing.channel.clone()))?;
        adapter.sender().send(outgoing).await
    }
}

/// Push kaynağından (bir kez alınmış abonelik) hub'a akıtan pompa.
///
/// `rx` kapanana dek ya da `cancel` sinyaline dek çalışır; her mesaj
/// [`ChannelHub::handle_incoming`]'e gider.
pub async fn pump_inbound(
    hub: Arc<ChannelHub>,
    mut rx: mpsc::Receiver<IncomingMessage>,
    cancel: CancellationToken,
) {
    loop {
        tokio::select! {
            _ = cancel.cancelled() => break,
            maybe = rx.recv() => match maybe {
                Some(incoming) => {
                    if hub.handle_incoming(incoming).await.is_err() {
                        break;
                    }
                }
                None => break,
            }
        }
    }
}

/// Hub'ın tüm adapter kaynaklarını çalışan pompa setini kurar:
/// her adapter için bir push-drain görevi (abonelik alınabilirse) ve bir
/// fetch döngüsü ([`PlatformAdapter::run_inbound`]).
///
/// Abonelikler tek-seferliktir: ikinci çağrıda push-drain görevi kurulmaz
/// (fetch döngüleri yine kurulur). Dönen handle'lar çağıranın sorumluluğundadır.
pub fn spawn_inbound_pumps(
    hub: Arc<ChannelHub>,
    cancel: CancellationToken,
) -> Vec<tokio::task::JoinHandle<()>> {
    let mut handles = Vec::new();
    for channel in hub.channels() {
        let Some(adapter) = hub.adapter(&channel) else {
            continue;
        };
        if let Some(subscription) = adapter.source().and_then(|source| source.subscribe()) {
            handles.push(tokio::spawn(pump_inbound(
                Arc::clone(&hub),
                subscription,
                cancel.clone(),
            )));
        }
        // Fetch döngüsü: long-poll/sync/WS akışları. `cancel` döngü
        // değişkeni tüketmesin: her turda klon taşınır.
        let loop_cancel = cancel.clone();
        handles.push(tokio::spawn(async move {
            match adapter.run_inbound(loop_cancel).await {
                Ok(()) => {}
                Err(error) => warn!(
                    channel = %channel,
                    error = %error,
                    "fetch döngüsü hata ile bitti"
                ),
            }
        }));
    }
    handles
}

/// Platform varsayılan hız sınırları (token bucket).
///
/// Değerler platformların belgelendirilmiş genel sınırlarının muhafazakâr
/// karşılığıdır (güncel: 2026-12):
/// * telegram — global ~30 mesaj/sn → burst 30, 1800/dk,
/// * discord — webhook 5 istek/2sn → burst 5, 150/dk,
/// * slack — Tier 1 ~1/sn → burst 1, 60/dk,
/// * matrix — homeserver'a bağlı; muhafazakâr → burst 5, 300/dk,
/// * whatsapp — işletmen başına ~80/dk → burst 20, 240/dk,
/// * webhook/rest/ws — iç kanallar; cömert → burst 50, 600/dk,
/// * bilinmeyen kanal — `webhook` varsayılanı.
#[must_use]
pub fn default_bucket(channel: &str) -> TokenBucket {
    match channel {
        "telegram" => TokenBucket::new(30, 1_800.0),
        "discord" => TokenBucket::new(5, 150.0),
        "slack" => TokenBucket::new(1, 60.0),
        "matrix" => TokenBucket::new(5, 300.0),
        "whatsapp" => TokenBucket::new(20, 240.0),
        // E-posta: insan-tempolu kanal; konservatif kova (10 patlama/60 dk).
        "email" => TokenBucket::new(10, 60.0),
        _ => TokenBucket::new(50, 600.0),
    }
}

#[cfg(feature = "discord")]
pub mod discord;
#[cfg(feature = "email")]
pub mod email;
#[cfg(feature = "matrix")]
pub mod matrix;
#[cfg(feature = "slack")]
pub mod slack;
#[cfg(feature = "telegram")]
pub mod telegram;
pub mod webhook;
#[cfg(feature = "whatsapp")]
pub mod whatsapp;

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;
    use crate::adapter::PushInboundSource;
    use crate::inbound::WebhookResponse;
    use crate::router::InMemorySessionStore;

    /// Kaydeden gönderici (platform testlerinde de kullanılır).
    pub(crate) struct RecordingSender {
        pub channel_name: String,
        pub sent: std::sync::Mutex<Vec<String>>,
    }

    impl RecordingSender {
        pub(crate) fn new(channel_name: &str) -> Arc<Self> {
            Arc::new(Self {
                channel_name: channel_name.to_owned(),
                sent: std::sync::Mutex::new(Vec::new()),
            })
        }
    }

    #[async_trait::async_trait]
    impl OutboundSender for RecordingSender {
        fn channel(&self) -> &str {
            &self.channel_name
        }

        async fn send(&self, message: OutgoingMessage) -> Result<DeliveryReceipt, GatewayError> {
            self.sent
                .lock()
                .unwrap()
                .push(format!("{}:{}", message.chat_id, message.text));
            Ok(DeliveryReceipt {
                message_id: Some("r1".into()),
                sent_at_ms: 0,
            })
        }
    }

    /// Test adapter'ı: iskelet sözleşmesini en yalın haliyle uygular.
    struct TestAdapter {
        channel_name: String,
        source: Arc<PushInboundSource>,
        webhook: Option<crate::inbound::FnWebhookReceiver>,
        sender: Arc<RecordingSender>,
    }

    impl TestAdapter {
        fn new(channel_name: &str) -> Self {
            Self {
                channel_name: channel_name.to_owned(),
                source: Arc::new(PushInboundSource::new(channel_name, 8)),
                webhook: None,
                sender: RecordingSender::new(channel_name),
            }
        }
    }

    impl PlatformAdapter for TestAdapter {
        fn channel(&self) -> &str {
            &self.channel_name
        }

        fn webhook(&self) -> Option<&dyn WebhookReceiver> {
            self.webhook.as_ref().map(|w| w as &dyn WebhookReceiver)
        }

        fn source(&self) -> Option<Arc<dyn InboundSource>> {
            Some(self.source.clone())
        }

        fn sender(&self) -> Arc<dyn OutboundSender> {
            self.sender.clone()
        }
    }

    fn hub() -> Arc<ChannelHub> {
        hub_with(AccessPolicy::AllowAll)
    }

    /// Politika verilmiş hub (testler).
    fn hub_with(policy: AccessPolicy) -> Arc<ChannelHub> {
        Arc::new(
            ChannelHub::new(
                SessionScope::PerChat,
                Arc::new(InMemorySessionStore::new()),
                Arc::new(crate::identity::DefaultIdentityResolver),
            )
            .with_policy(policy),
        )
    }

    #[tokio::test]
    async fn hub_routes_incoming_and_delivers_routed_messages() {
        let hub = hub();
        hub.mount(Arc::new(TestAdapter::new("telegram")));

        let mut routed = hub.routed().expect("ilk abonelik");
        let result = hub
            .handle_incoming(IncomingMessage::new("telegram", "42", "ali", "merhaba"))
            .await
            .unwrap();
        let routed_msg = result.expect("politikadan geçti");
        assert!(routed_msg.created);
        assert_eq!(routed_msg.identity.canonical_user, "telegram:ali");

        let received = routed.recv().await.unwrap();
        assert_eq!(received.message.text, "merhaba");
        assert_eq!(received.session_id, routed_msg.session_id);
    }

    #[tokio::test]
    async fn hub_policy_drops_unlisted_users_silently() {
        let hub = hub_with(AccessPolicy::allow_users(["telegram:ali"]));
        hub.mount(Arc::new(TestAdapter::new("telegram")));

        let dropped = hub
            .handle_incoming(IncomingMessage::new("telegram", "42", "veli", "selam"))
            .await
            .unwrap();
        assert!(dropped.is_none(), "listede olmayan kullanıcı düşer");

        let allowed = hub
            .handle_incoming(IncomingMessage::new("telegram", "42", "ali", "selam"))
            .await
            .unwrap();
        assert!(allowed.is_some());
    }

    #[tokio::test]
    async fn hub_send_routes_by_channel_and_missing_channel_errors() {
        let hub = hub();
        let adapter = Arc::new(TestAdapter::new("telegram"));
        hub.mount(adapter.clone() as Arc<dyn PlatformAdapter>);

        hub.send(OutgoingMessage::new("telegram", "42", "gönder"))
            .await
            .unwrap();
        assert_eq!(
            *adapter.sender.sent.lock().unwrap(),
            vec!["42:gönder".to_owned()]
        );

        let error = hub
            .send(OutgoingMessage::new("matrix", "42", "yok"))
            .await
            .unwrap_err();
        assert!(matches!(error, GatewayError::ChannelNotFound(_)));
    }

    #[tokio::test]
    async fn hub_dispatches_webhook_by_route() {
        let hub = hub();
        let mut adapter = TestAdapter::new("telegram");
        // Yalın webhook alıcı taklidi: FnWebhookReceiver + handler_fn.
        let seen = Arc::new(AtomicUsize::new(0));
        let seen_for_handler = Arc::clone(&seen);
        adapter.webhook = Some(crate::inbound::FnWebhookReceiver::new(
            "/hooks/telegram",
            crate::inbound::handler_fn(move |request| {
                let seen = Arc::clone(&seen_for_handler);
                async move {
                    seen.store(request.body.len(), Ordering::SeqCst);
                    Ok::<WebhookResponse, GatewayError>(WebhookResponse::ok(r#"{"ok":true}"#))
                }
            }),
        ));
        hub.mount(Arc::new(adapter));

        let hit = hub
            .dispatch_webhook(WebhookRequest {
                method: "POST".into(),
                path: "/hooks/telegram".into(),
                headers: vec![],
                body: b"x".to_vec(),
                query: None,
            })
            .await;
        assert_eq!(hit.status, 200);
        assert_eq!(seen.load(Ordering::SeqCst), 1);

        let miss = hub
            .dispatch_webhook(WebhookRequest {
                method: "POST".into(),
                path: "/hooks/bilinmeyen".into(),
                headers: vec![],
                body: Vec::new(),
                query: None,
            })
            .await;
        assert_eq!(miss.status, 404);
    }

    #[tokio::test]
    async fn spawn_pumps_drains_push_source_into_hub() {
        let hub = hub();
        let adapter = Arc::new(TestAdapter::new("slack"));
        hub.mount(adapter.clone() as Arc<dyn PlatformAdapter>);

        let cancel = CancellationToken::new();
        let mut handles = spawn_inbound_pumps(Arc::clone(&hub), cancel.clone());
        assert!(
            !handles.is_empty(),
            "push adapter için en az drain görevi kurulmalı"
        );

        adapter
            .source
            .sender()
            .send(IncomingMessage::new("slack", "C1", "U1", "hey"))
            .await
            .unwrap();

        let mut routed = hub.routed().unwrap();
        let received = tokio::time::timeout(std::time::Duration::from_secs(2), routed.recv())
            .await
            .expect("akış hub'a ulaşmalı")
            .unwrap();
        assert_eq!(received.message.text, "hey");
        assert_eq!(received.identity.canonical_user, "slack:U1");

        cancel.cancel();
        for handle in handles.drain(..) {
            handle.await.unwrap();
        }
    }

    #[tokio::test]
    async fn run_inbound_loop_feeds_shared_source_and_stops_on_cancel() {
        struct FetchAdapter {
            source: Arc<PushInboundSource>,
            iterations: AtomicUsize,
        }
        #[async_trait::async_trait]
        impl PlatformAdapter for FetchAdapter {
            fn channel(&self) -> &str {
                "matrix"
            }
            fn source(&self) -> Option<Arc<dyn InboundSource>> {
                Some(self.source.clone())
            }
            fn sender(&self) -> Arc<dyn OutboundSender> {
                RecordingSender::new("matrix")
            }
            async fn run_inbound(&self, cancel: CancellationToken) -> Result<(), GatewayError> {
                loop {
                    tokio::select! {
                        _ = cancel.cancelled() => return Ok(()),
                        _ = tokio::time::sleep(std::time::Duration::from_millis(5)) => {}
                    }
                    let turn = self.iterations.fetch_add(1, Ordering::SeqCst);
                    let message = IncomingMessage::new("matrix", "!r", "@ali", format!("t{turn}"));
                    if self.source.sender().send(message).await.is_err() {
                        return Ok(());
                    }
                }
            }
        }

        let adapter = Arc::new(FetchAdapter {
            source: Arc::new(PushInboundSource::new("matrix", 8)),
            iterations: AtomicUsize::new(0),
        });
        let hub = hub();
        hub.mount(adapter.clone());

        let cancel = CancellationToken::new();
        let handles = spawn_inbound_pumps(Arc::clone(&hub), cancel.clone());

        let mut routed = hub.routed().unwrap();
        let received = tokio::time::timeout(std::time::Duration::from_secs(2), routed.recv())
            .await
            .expect("fetch döngüsü hub'a yazmalı")
            .unwrap();
        assert!(received.message.text.starts_with('t'));
        assert_eq!(received.identity.canonical_user, "matrix:@ali");

        cancel.cancel();
        for handle in handles {
            handle.await.unwrap();
        }
        assert!(adapter.iterations.load(Ordering::SeqCst) >= 1);
    }

    #[test]
    fn default_buckets_cover_known_channels() {
        assert_eq!(default_bucket("slack").capacity(), 1.0);
        assert_eq!(default_bucket("telegram").capacity(), 30.0);
        assert_eq!(default_bucket("webhook").capacity(), 50.0);
        assert_eq!(
            default_bucket("bilinmeyen").capacity(),
            default_bucket("rest").capacity()
        );
    }

    #[test]
    fn hub_debug_lists_channels() {
        let hub = hub();
        hub.mount(Arc::new(TestAdapter::new("telegram")));
        hub.mount(Arc::new(TestAdapter::new("slack")));
        let debug = format!("{hub:?}");
        assert!(debug.contains("telegram"));
        assert!(debug.contains("slack"));
    }

    // --- İdempotency dedupe (Phase 4/J) ------------------------------------

    /// Dedupe'lu hub: aynı id'li mesaj ikinci kez engine'e akmaz; farklı
    /// id geçer. Dedupe'suz hub eski davranışını korur (opt-in sözleşmesi).
    #[tokio::test]
    async fn hub_dedupe_silently_drops_duplicates() {
        let deduper = Arc::new(MessageDeduper::new(64, 60_000));
        let hub = Arc::new(
            ChannelHub::new(
                SessionScope::PerChat,
                Arc::new(InMemorySessionStore::new()),
                Arc::new(crate::identity::DefaultIdentityResolver),
            )
            .with_dedupe(deduper),
        );
        hub.mount(Arc::new(TestAdapter::new("telegram")));

        let mut routed = hub.routed().expect("ilk abonelik");
        let first = IncomingMessage::new("telegram", "42", "ali", "merhaba").with_id("9001");
        let duplicate = IncomingMessage::new("telegram", "42", "ali", "merhaba").with_id("9001");
        let other = IncomingMessage::new("telegram", "42", "ali", "selam").with_id("9002");

        assert!(hub.handle_incoming(first).await.unwrap().is_some());
        assert!(
            hub.handle_incoming(duplicate).await.unwrap().is_none(),
            "aynı id ikinci kez engellendi"
        );
        assert!(
            hub.handle_incoming(other).await.unwrap().is_some(),
            "farklı id geçer"
        );

        // Engine'e yalnız 2 mesaj akmalı.
        routed.recv().await.unwrap();
        routed.recv().await.unwrap();
        assert!(routed.try_recv().is_err());
    }

    /// Dedupe'u geçen ama politikaya takılan kullanıcıların mesajları
    /// deftere girmez (ledger doldurma saldırısı kapısı kapalıdır).
    #[tokio::test]
    async fn hub_dedupe_records_only_policy_admitted_traffic() {
        let deduper = Arc::new(MessageDeduper::new(64, 60_000));
        let hub = Arc::new(
            ChannelHub::new(
                SessionScope::PerChat,
                Arc::new(InMemorySessionStore::new()),
                Arc::new(crate::identity::DefaultIdentityResolver),
            )
            .with_policy(AccessPolicy::allow_users(["telegram:ali"]))
            .with_dedupe(deduper.clone()),
        );
        hub.mount(Arc::new(TestAdapter::new("telegram")));

        let mut routed = hub.routed().expect("ilk abonelik");
        // Reddedilen kullanıcı: dedupe'a hiç gitmemeli.
        let rejected = IncomingMessage::new("telegram", "42", "saldırgan", "spam").with_id("1");
        assert!(
            hub.handle_incoming(rejected.clone())
                .await
                .unwrap()
                .is_none()
        );
        assert!(hub.handle_incoming(rejected).await.unwrap().is_none());
        assert_eq!(deduper.len(), 0, "reddedilen trafik deftere girmedi");

        // Kabul edilen kullanıcı: deftere girer, tekrarı düşer.
        let admitted = IncomingMessage::new("telegram", "42", "ali", "merhaba").with_id("2");
        assert!(
            hub.handle_incoming(admitted.clone())
                .await
                .unwrap()
                .is_some()
        );
        assert!(hub.handle_incoming(admitted).await.unwrap().is_none());
        assert_eq!(deduper.len(), 1);
        routed.recv().await.unwrap();
    }
}
