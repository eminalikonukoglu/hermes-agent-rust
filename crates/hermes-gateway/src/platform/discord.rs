//! Discord platform adapter'ı (Gateway WS + Bot API; feature `discord`).
//!
//! Referans: Discord Gateway v10 resmî protokolü + base-hermes
//! `plugins/platforms/discord` davranışı (SDK istemci; wire şeması burada
//! elle uygulanır). Kapsam:
//!
//! * **Gelen (Gateway WS):** [`DiscordGateway`] — `Hello` (op 10) bekler,
//!   `Identify` (op 2) gönderir, sunucu istediğinde `Heartbeat` (op 1)
//!   yanıtlar, `MESSAGE_CREATE` dispatch'lerini ([`op 0`]) normalize edip
//!   adapter arabelleğine yazar ([`crate::payload::discord::parse`]). `Resume`
//!   (op 6) uygulanmaz — bağlantı koparsa döngü biter ve yeniden bağlanma
//!   çağıranın sorumluluğundadır (kalan boşluk; bkz. `platform::mod` docs).
//! * **Giden:** [`DiscordBotSender`] — `POST /channels/{id}/messages`
//!   (`Authorization: Bot …`); legacy webhook yolu da kullanılabilir
//!   ([`crate::sender::discord::DiscordWebhookSender`]).
//!
//! `WsChannel` soyutlaması sayesinde ([`crate::ws::WsChannel`]) gateway
//! protokolü testlerde bellek-içi sahte bağlantıyla koşar.

use std::sync::Arc;

use async_trait::async_trait;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;
use tracing::warn;

use crate::adapter::{InboundSource, PushInboundSource};
use crate::error::GatewayError;
use crate::inbound::WebhookReceiver;
use crate::message::OutgoingMessage;
use crate::platform::{PlatformAdapter, default_bucket};
use crate::rate_limit::TokenBucket;
use crate::reliable::ReliableOutboundSender;
use crate::sender::{
    DeliveryReceipt, OutboundSender, default_http_client, error_from_response, retry_after_header,
};
use crate::util::now_unix_ms;
/// Varsayılan Discord Gateway adresi (JSON encoding, v10).
const DEFAULT_GATEWAY_URL: &str = "wss://gateway.discord.gg/?v=10&encoding=json";
/// Varsayılan REST API kökü.
const DEFAULT_API_BASE: &str = "https://discord.com/api/v10";
/// Varsayılan intent maskesi: GUILD_MESSAGES(512) + DIRECT_MESSAGES(4096) +
/// MESSAGE_CONTENT(32768) — bot mesajlarını okumak için gereken küme.
const DEFAULT_INTENTS: u64 = 512 | 4096 | 32_768;

/// Discord adapter yapılandırması.
#[derive(Debug, Clone, Deserialize)]
pub struct DiscordConfig {
    /// Bot token (`Authorization: Bot …` + Gateway Identify).
    pub bot_token: String,
    /// Gateway adresi (testler için override).
    #[serde(default)]
    pub gateway_url: Option<String>,
    /// REST API kökü (testler için override).
    #[serde(default)]
    pub api_base: Option<String>,
    /// Intent maskesi (varsayılan: mesaj okuma kümesi).
    #[serde(default)]
    pub intents: Option<u64>,
    /// Gateway WS'i etkinleştir (`run_inbound` gerçek bağlanma yapar).
    #[serde(default = "default_true")]
    pub gateway_enabled: bool,
    /// Rate limit bucket kapasitesi (varsayılan: platform tablosu).
    #[serde(default)]
    pub capacity: Option<u32>,
    /// Rate limit ortalama hızı — dakikada mesaj (varsayılan: platform tablosu).
    #[serde(default)]
    pub per_minute: Option<f64>,
}

fn default_true() -> bool {
    true
}

/// Discord Gateway protokol döngüsü.
pub struct DiscordGateway {
    /// Hazır bağlantı (adapter testi sahte verir; üretim adapter
    /// `TungsteniteWs::connect` ile kurar).
    conn: Option<Arc<dyn crate::ws::WsChannel>>,
    gateway_url: String,
    bot_token: String,
    intents: u64,
    sink: tokio::sync::mpsc::Sender<crate::message::IncomingMessage>,
}

impl std::fmt::Debug for DiscordGateway {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DiscordGateway")
            .field("gateway_url", &self.gateway_url)
            .finish_non_exhaustive()
    }
}

impl DiscordGateway {
    /// Hazır bağlantıyla kurar (testler).
    #[must_use]
    pub fn with_connection(
        conn: Arc<dyn crate::ws::WsChannel>,
        bot_token: impl Into<String>,
        intents: u64,
        sink: tokio::sync::mpsc::Sender<crate::message::IncomingMessage>,
    ) -> Self {
        Self {
            conn: Some(conn),
            gateway_url: DEFAULT_GATEWAY_URL.into(),
            bot_token: bot_token.into(),
            intents,
            sink,
        }
    }

    /// Yapılandırmayla kurar (bağlantı [`Self::run`]'da açılır).
    #[must_use]
    pub fn new(
        config: &DiscordConfig,
        sink: tokio::sync::mpsc::Sender<crate::message::IncomingMessage>,
    ) -> Self {
        Self {
            conn: None,
            gateway_url: config
                .gateway_url
                .clone()
                .unwrap_or_else(|| DEFAULT_GATEWAY_URL.into()),
            bot_token: config.bot_token.clone(),
            intents: config.intents.unwrap_or(DEFAULT_INTENTS),
            sink,
        }
    }

    /// Tek bağlantılı gateway oturumu: Hello → Identify → event pump.
    ///
    /// Döngü `cancel` ya da bağlantı kapanışında temiz biter. `Reconnect`
    /// (op 7) de temiz bitiş sayılır (yeniden bağlanma çağıranın işi).
    /// Bağlantı [`crate::ws::WsChannel`] soyutlamasıyla verilir — testler
    /// bellek-içi sahte bağlantıyla aynı protokolü koşar.
    pub async fn run_session(
        &self,
        conn: Arc<dyn crate::ws::WsChannel>,
        cancel: CancellationToken,
    ) -> Result<(), GatewayError> {
        // 1) Hello (op 10) bekle.
        let hello = tokio::select! {
            _ = cancel.cancelled() => return Ok(()),
            frame = conn.recv() => frame,
        };
        let Some(Ok(hello_text)) = hello else {
            return Ok(());
        };
        let hello: Value = serde_json::from_str(&hello_text)?;
        if hello.get("op").and_then(Value::as_i64) != Some(10) {
            return Err(GatewayError::Http {
                status: 0,
                message: format!(
                    "gateway Hello beklenirken op={}",
                    hello.get("op").and_then(Value::as_i64).unwrap_or(-1)
                ),
            });
        }
        let heartbeat_interval_ms = hello
            .pointer("/d/heartbeat_interval")
            .and_then(Value::as_u64)
            .unwrap_or(41_250)
            .clamp(1_000, 120_000);

        // 2) Identify (op 2).
        conn.send(&serde_json::to_string(&json!({
            "op": 2,
            "d": {
                "token": self.bot_token,
                "intents": self.intents,
                "properties": {
                    "os": "linux",
                    "browser": concat!("hermes-gateway/", env!("CARGO_PKG_VERSION")),
                    "device": "hermes-gateway"
                }
            }
        }))?)
        .await?;

        // 3) Event pump: dispatch → normalize; op 1 → Heartbeat yanıtı.
        let mut last_seq: i64 = 0;
        let mut heartbeat =
            tokio::time::interval(std::time::Duration::from_millis(heartbeat_interval_ms));
        heartbeat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        // İlk tick anında dolar; Identify'dan hemen sonra heartbeat
        // göndermemek için tüketilir (test determinizmi + protokol temizliği).
        heartbeat.tick().await;
        loop {
            tokio::select! {
                _ = cancel.cancelled() => return Ok(()),
                _ = heartbeat.tick() => {
                    conn.send(&serde_json::to_string(&json!({
                        "op": 1, "d": last_seq
                    }))?)
                    .await?;
                }
                frame = conn.recv() => match frame {
                    None => return Ok(()),
                    Some(Err(error)) => return Err(error),
                    Some(Ok(text)) => {
                        let payload: Value = match serde_json::from_str(&text) {
                            Ok(value) => value,
                            Err(error) => {
                                warn!(error = %error, "discord karesi JSON değil; atlandı");
                                continue;
                            }
                        };
                        match payload.get("op").and_then(Value::as_i64) {
                            Some(0) => {
                                if let Some(seq) = payload.get("s").and_then(Value::as_i64) {
                                    last_seq = seq;
                                }
                                let event_type = payload.get("t").and_then(Value::as_str).unwrap_or("");
                                if event_type.eq_ignore_ascii_case("message_create")
                                    && let Err(error) = self.forward_dispatch(&payload).await
                                {
                                    return Err(error);
                                }
                            }
                            Some(1) => {
                                // Sunucu istedi: hemen Heartbeat.
                                conn.send(&serde_json::to_string(&json!({
                                    "op": 1, "d": last_seq
                                }))?)
                                .await?;
                            }
                            Some(11) => { /* Heartbeat ACK */ }
                            Some(7) | Some(9) => {
                                // Reconnect/Invalid session: temiz bitiş.
                                warn!("discord gateway yeniden bağlanma istedi (op 7/9)");
                                return Ok(());
                            }
                            _ => {}
                        }
                    }
                }
            }
        }
    }

    /// MESSAGE_CREATE dispatch'ini normalize edip sink'e yazar.
    async fn forward_dispatch(&self, payload: &Value) -> Result<(), GatewayError> {
        match crate::payload::discord::parse(payload) {
            Ok(Some(message)) => self
                .sink
                .send(message)
                .await
                .map_err(|_| GatewayError::Other("discord arabelleği kapandı".into())),
            Ok(None) => Ok(()),
            Err(error) => {
                // Bozuk tek event döngüyü öldürmez (warn + skip).
                warn!(error = %error, "discord MESSAGE_CREATE normalize edilemedi; atlandı");
                Ok(())
            }
        }
    }

    /// Gateway döngüsü: verilen/hazır bağlantıyla tek oturum; bağlantı
    /// verilmemişse gerçek `TungsteniteWs::connect` ile kurulur. Oturum
    /// kapanırsa 1 sn backoff ile yeniden bağlanır (`cancel`e dek).
    pub async fn run(&self, cancel: CancellationToken) -> Result<(), GatewayError> {
        loop {
            let conn: Arc<dyn crate::ws::WsChannel> = match &self.conn {
                Some(existing) => Arc::clone(existing),
                None => Arc::new(crate::ws::TungsteniteWs::connect(&self.gateway_url).await?),
            };
            tokio::select! {
                _ = cancel.cancelled() => return Ok(()),
                session = self.run_session(conn, cancel.clone()) => match session {
                    Ok(()) => {
                        // Sahte bağlantı kapanışı: yeniden bağlanmayı dene;
                        // gerçek bağlantıda da aynı davranış geçerli.
                    }
                    Err(error) => {
                        warn!(error = %error, "discord gateway oturumu hata ile bitti");
                    }
                }
            }
            tokio::select! {
                _ = cancel.cancelled() => return Ok(()),
                _ = tokio::time::sleep(std::time::Duration::from_secs(1)) => {}
            }
        }
    }
}

/// Discord Bot API göndericisi: `POST /channels/{id}/messages`.
#[derive(Debug, Clone)]
pub struct DiscordBotSender {
    http: reqwest::Client,
    api_base: String,
    bot_token: String,
}

impl DiscordBotSender {
    /// Varsayılan API kökü ile gönderici.
    #[must_use]
    pub fn new(bot_token: impl Into<String>) -> Self {
        Self::with_base_url(bot_token, DEFAULT_API_BASE, default_http_client())
    }

    /// Kök + istemci dışarıdan verilir (testler: wiremock).
    #[must_use]
    pub fn with_base_url(
        bot_token: impl Into<String>,
        api_base: impl Into<String>,
        http: reqwest::Client,
    ) -> Self {
        Self {
            http,
            api_base: api_base.into().trim_end_matches('/').to_owned(),
            bot_token: bot_token.into(),
        }
    }

    /// Gövde sözleşmesi webhook göndericisiyle aynıdır (tek kaynak:
    /// [`crate::sender::discord::DiscordWebhookSender::build_body`]).
    #[must_use]
    pub fn build_body(message: &OutgoingMessage) -> Value {
        crate::sender::discord::DiscordWebhookSender::build_body(message)
    }
}

#[async_trait]
impl OutboundSender for DiscordBotSender {
    fn channel(&self) -> &str {
        "discord"
    }

    async fn send(&self, message: OutgoingMessage) -> Result<DeliveryReceipt, GatewayError> {
        let url = format!("{}/channels/{}/messages", self.api_base, message.chat_id);
        let response = self
            .http
            .post(&url)
            .header("authorization", format!("Bot {}", self.bot_token))
            .json(&Self::build_body(&message))
            .send()
            .await
            .map_err(|err| GatewayError::Network(err.to_string()))?;

        let status = response.status().as_u16();
        let retry_after = retry_after_header(&response);
        let body = response
            .text()
            .await
            .map_err(|err| GatewayError::Network(err.to_string()))?;
        if !(200..300).contains(&status) {
            return Err(error_from_response(status, retry_after.as_deref(), body));
        }
        let payload: Value = serde_json::from_str(&body)?;
        Ok(DeliveryReceipt {
            message_id: payload.get("id").and_then(Value::as_str).map(str::to_owned),
            sent_at_ms: now_unix_ms(),
        })
    }
}

/// Discord adapter: Gateway WS + Bot API gönderici.
pub struct DiscordAdapter {
    source: Arc<PushInboundSource>,
    gateway: Option<DiscordGateway>,
    sender: Arc<ReliableOutboundSender>,
}

impl std::fmt::Debug for DiscordAdapter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DiscordAdapter")
            .field("channel", &"discord")
            .field("gateway_enabled", &self.gateway.is_some())
            .finish()
    }
}

impl DiscordAdapter {
    /// Yapılandırmadan kurar (gerçek WS bağlantısı `run_inbound`'ta).
    ///
    /// # Hatalar
    /// [`GatewayError::Config`] — token boş.
    pub fn new(config: DiscordConfig) -> Result<Self, GatewayError> {
        Self::with_parts(config, default_http_client(), None)
    }

    /// HTTP istemcisi + hazır WS bağlantısı dışarıdan verilir (testler).
    ///
    /// # Hatalar
    /// [`GatewayError::Config`] — token boş.
    pub fn with_parts(
        config: DiscordConfig,
        http: reqwest::Client,
        gateway_conn: Option<Arc<dyn crate::ws::WsChannel>>,
    ) -> Result<Self, GatewayError> {
        if config.bot_token.trim().is_empty() {
            return Err(GatewayError::Config("bot_token boş".into()));
        }
        let source = Arc::new(PushInboundSource::new("discord", 64));
        let gateway = config.gateway_enabled.then(|| match &gateway_conn {
            Some(conn) => DiscordGateway::with_connection(
                Arc::clone(conn),
                config.bot_token.clone(),
                config.intents.unwrap_or(DEFAULT_INTENTS),
                source.sender(),
            ),
            None => DiscordGateway::new(&config, source.sender()),
        });
        let transport = DiscordBotSender::with_base_url(
            config.bot_token.clone(),
            config
                .api_base
                .clone()
                .unwrap_or_else(|| DEFAULT_API_BASE.into()),
            http,
        );
        let default = default_bucket("discord");
        let sender = Arc::new(ReliableOutboundSender::new(
            Arc::new(transport),
            TokenBucket::new(
                config.capacity.unwrap_or(default.capacity() as u32),
                config.per_minute.unwrap_or(default.per_minute()),
            ),
            crate::delivery::RetryPolicy::default(),
        ));
        Ok(Self {
            source,
            gateway,
            sender,
        })
    }
}

#[async_trait]
impl PlatformAdapter for DiscordAdapter {
    fn channel(&self) -> &str {
        "discord"
    }

    fn webhook(&self) -> Option<&dyn WebhookReceiver> {
        None
    }

    fn source(&self) -> Option<Arc<dyn InboundSource>> {
        Some(self.source.clone())
    }

    fn sender(&self) -> Arc<dyn OutboundSender> {
        self.sender.clone()
    }

    async fn run_inbound(&self, cancel: CancellationToken) -> Result<(), GatewayError> {
        match &self.gateway {
            Some(gateway) => gateway.run(cancel).await,
            None => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use serde_json::json;
    use std::time::Duration;
    use wiremock::matchers::{method, path_regex};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    fn config() -> DiscordConfig {
        DiscordConfig {
            bot_token: "BOT-TOKEN".into(),
            gateway_url: None,
            api_base: None,
            intents: None,
            gateway_enabled: true,
            capacity: None,
            per_minute: None,
        }
    }

    #[tokio::test]
    async fn gateway_session_identifies_forwards_dispatch_and_answers_heartbeat() {
        let (mock_conn, peer) = crate::ws::MockWsChannel::pair();
        let conn: Arc<dyn crate::ws::WsChannel> = Arc::new(mock_conn);
        let (tx, mut rx) = tokio::sync::mpsc::channel(8);
        let gateway = DiscordGateway::with_connection(Arc::clone(&conn), "BOT-TOKEN", 33_792, tx);

        let cancel = CancellationToken::new();
        let session = tokio::spawn({
            let conn = Arc::clone(&conn);
            let cancel = cancel.clone();
            async move { gateway.run_session(conn, cancel).await }
        });

        // 1) Hello.
        peer.push(
            &json!({ "op": 10, "d": { "heartbeat_interval": 41_250 }, "s": null, "t": null })
                .to_string(),
        )
        .await;
        // 2) Identify beklenir.
        let identify = tokio::time::timeout(Duration::from_secs(2), peer.recv_sent())
            .await
            .expect("Identify gönderilmeli")
            .unwrap();
        let identify_value: Value = serde_json::from_str(&identify).unwrap();
        assert_eq!(identify_value["op"], json!(2));
        assert_eq!(identify_value["d"]["token"], json!("BOT-TOKEN"));
        assert_eq!(identify_value["d"]["intents"], json!(33_792));

        // 3) MESSAGE_CREATE dispatch → normalize.
        peer.push(
            &json!({
                "op": 0, "s": 7, "t": "MESSAGE_CREATE",
                "d": {
                    "id": "1001",
                    "channel_id": "ch-1",
                    "author": { "id": "u-1", "username": "kerem", "bot": false },
                    "content": "gateway ping",
                    "referenced_message": { "id": "999" }
                }
            })
            .to_string(),
        )
        .await;
        let incoming = tokio::time::timeout(Duration::from_secs(2), rx.recv())
            .await
            .expect("dispatch normalize edilmeli")
            .unwrap();
        assert_eq!(incoming.text, "gateway ping");
        assert_eq!(incoming.chat_id, "ch-1");
        assert_eq!(incoming.reply_to.as_deref(), Some("999"));

        // 4) Sunucu Heartbeat ister → op 1 + son seq yanıtı.
        peer.push(&json!({ "op": 1 }).to_string()).await;
        let heartbeat = tokio::time::timeout(Duration::from_secs(2), peer.recv_sent())
            .await
            .expect("Heartbeat yanıtlanmalı")
            .unwrap();
        let heartbeat_value: Value = serde_json::from_str(&heartbeat).unwrap();
        assert_eq!(heartbeat_value["op"], json!(1));
        assert_eq!(heartbeat_value["d"], json!(7));

        cancel.cancel();
        let _ = session.await.unwrap();
    }

    #[tokio::test]
    async fn gateway_reconnect_op_ends_session_cleanly() {
        let (mock_conn, peer) = crate::ws::MockWsChannel::pair();
        let conn: Arc<dyn crate::ws::WsChannel> = Arc::new(mock_conn);
        let (tx, _rx) = tokio::sync::mpsc::channel(8);
        let gateway = DiscordGateway::with_connection(Arc::clone(&conn), "BOT-TOKEN", 33_792, tx);

        let cancel = CancellationToken::new();
        let session = tokio::spawn({
            let conn = Arc::clone(&conn);
            let cancel = cancel.clone();
            async move { gateway.run_session(conn, cancel).await }
        });
        peer.push(&json!({ "op": 10, "d": { "heartbeat_interval": 41_250 } }).to_string())
            .await;
        let _identify = peer.recv_sent().await;
        // Reconnect: döngü temiz biter (yeniden bağlanma adapter katmanında).
        peer.push(&json!({ "op": 7 }).to_string()).await;
        let result = tokio::time::timeout(Duration::from_secs(2), session)
            .await
            .expect("op 7 temiz bitiş")
            .unwrap();
        assert!(result.is_ok());
    }

    #[tokio::test]
    async fn bot_sender_posts_message_with_bot_auth() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path_regex(r"/channels/555/messages"))
            .and(wiremock::matchers::header("authorization", "Bot BOT-TOKEN"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "id": "9001"
            })))
            .expect(1)
            .mount(&server)
            .await;

        let sender =
            DiscordBotSender::with_base_url("BOT-TOKEN", server.uri(), default_http_client());
        let receipt = sender
            .send(OutgoingMessage::new("discord", "555", "discord selam"))
            .await
            .unwrap();
        assert_eq!(receipt.message_id.as_deref(), Some("9001"));
    }

    #[tokio::test]
    async fn adapter_requires_token_and_routes_through_hub() {
        let mut cfg = config();
        cfg.bot_token = String::new();
        assert!(matches!(
            DiscordAdapter::new(cfg).unwrap_err(),
            GatewayError::Config(_)
        ));

        // Hub turu: sahte gateway bağlantısıyla.
        let (conn, peer) = crate::ws::MockWsChannel::pair();
        let adapter =
            DiscordAdapter::with_parts(config(), default_http_client(), Some(Arc::new(conn)))
                .unwrap();
        let hub = Arc::new(crate::platform::ChannelHub::new(
            crate::router::SessionScope::PerChat,
            Arc::new(crate::router::InMemorySessionStore::new()),
            Arc::new(crate::identity::DefaultIdentityResolver),
        ));
        hub.mount(Arc::new(adapter));

        let cancel = CancellationToken::new();
        let mut handles = crate::platform::spawn_inbound_pumps(Arc::clone(&hub), cancel.clone());
        let mut routed = hub.routed().unwrap();

        peer.push(&json!({ "op": 10, "d": { "heartbeat_interval": 41_250 } }).to_string())
            .await;
        let _identify = peer.recv_sent().await;
        peer.push(
            &json!({
                "op": 0, "s": 3, "t": "MESSAGE_CREATE",
                "d": {
                    "id": "1002",
                    "channel_id": "ch-2",
                    "author": { "id": "u-2", "bot": false },
                    "content": "hub'a düş"
                }
            })
            .to_string(),
        )
        .await;

        let routed_msg = tokio::time::timeout(Duration::from_secs(2), routed.recv())
            .await
            .expect("gateway dispatch hub'a ulaşmalı")
            .unwrap();
        assert_eq!(routed_msg.message.text, "hub'a düş");
        assert_eq!(routed_msg.identity.canonical_user, "discord:u-2");

        cancel.cancel();
        for handle in handles.drain(..) {
            handle.await.unwrap();
        }
    }
}
