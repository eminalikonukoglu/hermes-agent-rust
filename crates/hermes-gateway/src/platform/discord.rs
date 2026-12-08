//! Discord platform adapter'ı (Gateway WS + Bot API; feature `discord`).
//!
//! Referans: Discord Gateway v10 resmî protokolü + base-hermes
//! `plugins/platforms/discord` davranışı (SDK istemci; wire şeması burada
//! elle uygulanır). Kapsam:
//!
//! * **Gelen (Gateway WS):** [`DiscordGateway`] — `Hello` (op 10) bekler,
//!   `Identify` (op 2) gönderir, sunucu istediğinde `Heartbeat` (op 1)
//!   yanıtlar, `MESSAGE_CREATE` dispatch'lerini (op 0) normalize edip
//!   adapter arabelleğine yazar ([`crate::payload::discord::parse`]).
//!   **Oturum düşerse:** `Reconnect` (op 7) ve `Invalid Session` (op 9)
//!   sonrasında sequence + session-id taşıyarak `Resume` (op 6) denenir;
//!   resume edilemez oturumda taze `Identify`'a düşülür; yeniden bağlanma
//!   [`ReconnectPolicy`] ile üstel backoff'lu döngüdedir. Heartbeat ACK
//!   gözcüsü, sessizce ölen bağlantıyı da kopmuş sayar.
//! * **Giden:** [`DiscordBotSender`] — `POST /channels/{id}/messages`
//!   (`Authorization: Bot …`); legacy webhook yolu da kullanılabilir
//!   ([`crate::sender::discord::DiscordWebhookSender`]).
//!
//! `WsChannel` soyutlaması ([`crate::ws::WsChannel`]) sayesinde gateway
//! protokolü testlerde bellek-içi sahte bağlantıyla koşar.

use std::sync::Arc;
use std::time::Duration;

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
    /// Yeniden bağlanma backoff tabanı (ms; varsayılan 1 000).
    #[serde(default)]
    pub reconnect_base_ms: Option<u64>,
    /// Yeniden bağlanma backoff tavanı (ms; varsayılan 30 000).
    #[serde(default)]
    pub reconnect_max_ms: Option<u64>,
    /// Art arda başarısız yeniden bağlanma deneme sınırı
    /// (`None` = sonsuz deneme; sınır aşılırsa adapter hata ile durur).
    #[serde(default)]
    pub reconnect_max_attempts: Option<u32>,
}

fn default_true() -> bool {
    true
}

/// Resume'e taşınan oturum durumu: session-id + son işlenen sequence.
///
/// Bir oturum düştüğünde [`DiscordGateway::run`] yeni bağlantıda `Resume`
/// (op 6) gönderir; resume edilemezse (`Invalid Session`, `d=false`) durum
/// sıfırlanır ve taze `Identify` gönderilir.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GatewaySessionState {
    /// `READY` (op 0, t="READY") ile verilen oturum kimliği.
    pub session_id: Option<String>,
    /// Son işlenen dispatch (op 0) sequence numarası (0 = henüz yok).
    pub last_seq: i64,
}

/// Tek WS oturumunun bitiş biçimi.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionExit {
    /// `cancel` sinyali; yeniden bağlanma denemesi yok.
    Cancelled,
    /// Transport kapandı (`recv` → `None`) ya da heartbeat ACK gözcüsü
    /// sessiz ölü bağlantıyı yakaladı.
    Dropped,
    /// Sunucu `Reconnect` (op 7) istedi; RESUME denenebilir.
    Reconnect,
    /// `Invalid Session` (op 9): `resumable` sunucu kararını taşır —
    /// `false` ise taze `Identify` zorunludur.
    InvalidSession {
        /// Sunucu resume'a izin verdi mi (`d` alanı)?
        resumable: bool,
    },
}

/// Tek WS oturumunun sonucu: bitiş + oturum kuruldu mu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SessionOutcome {
    /// Nasıl bitti.
    pub exit: SessionExit,
    /// Bu oturum `READY`/`RESUMED` gördüyse `true` (backoff sıfırlama sinyali).
    pub established: bool,
}

/// WS bağlantı kaynağı: yeniden bağlanma döngüsünün bağlantı üretimi.
///
/// Resume akışı bağlantı başına bir kez Hello alır; döngü her denemede
/// bu trait'ten taze bağlantı ister (testler: ardışık sahte bağlantı listesi).
#[async_trait]
pub trait WsConnector: Send + Sync {
    /// Yeni bir Gateway bağlantısı açar.
    ///
    /// # Hatalar
    /// Bağlantı/el sıkışma hatası [`GatewayError::Network`].
    async fn connect(&self) -> Result<Arc<dyn crate::ws::WsChannel>, GatewayError>;
}

/// [`TungsteniteWs`] gerçekleyen üretim bağlayıcısı.
#[derive(Debug, Clone)]
pub struct TungsteniteConnector {
    url: String,
}

impl TungsteniteConnector {
    /// Adresle kurar (`wss://…?v=10&encoding=json`).
    #[must_use]
    pub fn new(url: impl Into<String>) -> Self {
        Self { url: url.into() }
    }
}

#[async_trait]
impl WsConnector for TungsteniteConnector {
    async fn connect(&self) -> Result<Arc<dyn crate::ws::WsChannel>, GatewayError> {
        Ok(Arc::new(crate::ws::TungsteniteWs::connect(&self.url).await?))
    }
}

/// Tek hazır bağlantıyı her çağrıda döndüren bağlayıcı (tek-bağlantı modu:
/// [`DiscordGateway::with_connection`] test/kampus senaryoları).
struct PinnedConnector {
    conn: Arc<dyn crate::ws::WsChannel>,
}

#[async_trait]
impl WsConnector for PinnedConnector {
    async fn connect(&self) -> Result<Arc<dyn crate::ws::WsChannel>, GatewayError> {
        Ok(Arc::clone(&self.conn))
    }
}

/// Yeniden bağlanma backoff politikası: `min(tavan, taban * 2^(deneme-1))`.
///
/// Deterministiktir (jitter yok — offline testler seriye bağlanır);
/// `READY`/`RESUMED` ile oturum kurulduğunda sayaç sıfırlanır.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReconnectPolicy {
    /// İlk bekleme (ms).
    pub base_ms: u64,
    /// Tavan (ms).
    pub max_ms: u64,
    /// Art arda başarısız deneme sınırı (`None` = sonsuz).
    pub max_attempts: Option<u32>,
}

impl ReconnectPolicy {
    /// 1 sn taban, 30 sn tavan, sonsuz deneme.
    pub const DEFAULT: Self = Self {
        base_ms: 1_000,
        max_ms: 30_000,
        max_attempts: None,
    };

    /// Taban/tavan verir; deneme sınırı sonsuz.
    #[must_use]
    pub fn new(base_ms: u64, max_ms: u64) -> Self {
        Self {
            base_ms,
            max_ms,
            max_attempts: None,
        }
    }

    /// `attempt` (1-tabanlı) gecikmesi (ms): `min(tavan, taban * 2^(deneme-1))`.
    /// Katlama `saturating_mul` ile yürür; taşma/taşan değer tavana kırpılır.
    #[must_use]
    pub fn delay_for(&self, attempt: u32) -> u64 {
        let rounds = attempt.saturating_sub(1);
        let mut delay = self.base_ms.max(1);
        for _ in 0..rounds.min(63) {
            delay = delay.saturating_mul(2);
            if delay >= self.max_ms {
                return self.max_ms;
            }
        }
        delay.min(self.max_ms)
    }
}

impl Default for ReconnectPolicy {
    fn default() -> Self {
        Self::DEFAULT
    }
}

/// Discord Gateway protokol döngüsü.
pub struct DiscordGateway {
    /// Bağlantı kaynağı (test: sahte bağlantı listesi; üretim: tungstenite).
    connector: Arc<dyn WsConnector>,
    gateway_url: String,
    bot_token: String,
    intents: u64,
    sink: tokio::sync::mpsc::Sender<crate::message::IncomingMessage>,
    policy: ReconnectPolicy,
}

impl std::fmt::Debug for DiscordGateway {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DiscordGateway")
            .field("gateway_url", &self.gateway_url)
            .field("policy", &self.policy)
            .finish_non_exhaustive()
    }
}

impl DiscordGateway {
    /// Hazır bağlantıyla kurar (tek-bağlantı modu; testler).
    #[must_use]
    pub fn with_connection(
        conn: Arc<dyn crate::ws::WsChannel>,
        bot_token: impl Into<String>,
        intents: u64,
        sink: tokio::sync::mpsc::Sender<crate::message::IncomingMessage>,
    ) -> Self {
        Self {
            connector: Arc::new(PinnedConnector { conn }),
            gateway_url: DEFAULT_GATEWAY_URL.into(),
            bot_token: bot_token.into(),
            intents,
            sink,
            policy: ReconnectPolicy::DEFAULT,
        }
    }

    /// Hazır bağlayıcıyla kurar (testler: ardışık sahte bağlantılar).
    #[must_use]
    pub fn with_connector(
        connector: Arc<dyn WsConnector>,
        bot_token: impl Into<String>,
        intents: u64,
        sink: tokio::sync::mpsc::Sender<crate::message::IncomingMessage>,
    ) -> Self {
        Self {
            connector,
            gateway_url: DEFAULT_GATEWAY_URL.into(),
            bot_token: bot_token.into(),
            intents,
            sink,
            policy: ReconnectPolicy::DEFAULT,
        }
    }

    /// Yapılandırmayla kurar (bağlantı [`Self::run`]'da açılır).
    #[must_use]
    pub fn new(
        config: &DiscordConfig,
        sink: tokio::sync::mpsc::Sender<crate::message::IncomingMessage>,
    ) -> Self {
        let gateway_url = config
            .gateway_url
            .clone()
            .unwrap_or_else(|| DEFAULT_GATEWAY_URL.into());
        let policy = ReconnectPolicy {
            base_ms: config.reconnect_base_ms.unwrap_or(ReconnectPolicy::DEFAULT.base_ms),
            max_ms: config.reconnect_max_ms.unwrap_or(ReconnectPolicy::DEFAULT.max_ms),
            max_attempts: config.reconnect_max_attempts,
        };
        Self {
            connector: Arc::new(TungsteniteConnector::new(gateway_url.clone())),
            gateway_url,
            bot_token: config.bot_token.clone(),
            intents: config.intents.unwrap_or(DEFAULT_INTENTS),
            sink,
            policy,
        }
    }

    /// Backoff politikasını değiştiren akıcı kurucu (testler).
    #[must_use]
    pub fn with_policy(mut self, policy: ReconnectPolicy) -> Self {
        self.policy = policy;
        self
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
        let mut state = GatewaySessionState::default();
        self.run_session_stateful(conn, cancel, &mut state)
            .await
            .map(|_| ())
    }

    /// Durum taşıyan oturum: `state.session_id` doluysa `Identify` yerine
    /// `Resume` (op 6) gönderir; `READY`/`RESUMED` oturumu kurulu sayar.
    ///
    /// Heartbeat ACK gözcüsü: son trafikten `2 * interval` süre içinde hiçbir
    /// sunucu karesi gelmezse bağlantı ölü sayılır ([`SessionExit::Dropped`])
    /// — sessiz kopukluk transport hatası üretmez.
    async fn run_session_stateful(
        &self,
        conn: Arc<dyn crate::ws::WsChannel>,
        cancel: CancellationToken,
        state: &mut GatewaySessionState,
    ) -> Result<SessionOutcome, GatewayError> {
        // 1) Hello (op 10) bekle.
        let hello = tokio::select! {
            _ = cancel.cancelled() => return Ok(SessionOutcome { exit: SessionExit::Cancelled, established: false }),
            frame = conn.recv() => frame,
        };
        let Some(Ok(hello_text)) = hello else {
            return Ok(SessionOutcome { exit: SessionExit::Dropped, established: false });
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

        // 2) Oturum açılışı: resume edilebilir durumda Resume (op 6),
        //    aksi halde taze Identify (op 2).
        let mut established = false;
        match state.session_id.as_deref() {
            Some(session_id) => {
                conn.send(&serde_json::to_string(&json!({
                    "op": 6,
                    "d": {
                        "token": self.bot_token,
                        "session_id": session_id,
                        "seq": state.last_seq
                    }
                }))?)
                .await?;
            }
            None => {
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
            }
        }
        // Gözcü çapası: son görülen sunucu trafiği (Identify anından itibaren).
        let mut last_traffic = std::time::Instant::now();

        // 3) Event pump: dispatch → normalize; op 1 → Heartbeat yanıtı;
        //    gözcü → sessiz ölü bağlantı tespiti.
        let heartbeat_interval = Duration::from_millis(heartbeat_interval_ms);
        let mut heartbeat = tokio::time::interval(heartbeat_interval);
        heartbeat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        // İlk tick anında dolar; Identify'dan hemen sonra heartbeat
        // göndermemek için tüketilir (test determinizmi + protokol temizliği).
        heartbeat.tick().await;
        loop {
            tokio::select! {
                _ = cancel.cancelled() => {
                    return Ok(SessionOutcome { exit: SessionExit::Cancelled, established });
                }
                _ = heartbeat.tick() => {
                    // Gözcü: 2 interval'dır ses yok → bağlantı ölmüş sayılır.
                    if last_traffic.elapsed() > heartbeat_interval * 2 {
                        warn!(
                            sess = ?state.session_id,
                            seq = state.last_seq,
                            "discord gateway heartbeat ACK gelmedi; oturum düştü sayılıyor"
                        );
                        return Ok(SessionOutcome { exit: SessionExit::Dropped, established });
                    }
                    conn.send(&serde_json::to_string(&json!({
                        "op": 1, "d": state.last_seq
                    }))?)
                    .await?;
                }
                frame = conn.recv() => match frame {
                    None => {
                        return Ok(SessionOutcome { exit: SessionExit::Dropped, established });
                    }
                    Some(Err(error)) => return Err(error),
                    Some(Ok(text)) => {
                        last_traffic = std::time::Instant::now();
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
                                    state.last_seq = seq;
                                }
                                let event_type =
                                    payload.get("t").and_then(Value::as_str).unwrap_or("");
                                if event_type.eq_ignore_ascii_case("ready") {
                                    state.session_id = payload
                                        .pointer("/d/session_id")
                                        .and_then(Value::as_str)
                                        .map(str::to_owned);
                                }
                                if event_type.eq_ignore_ascii_case("ready")
                                    || event_type.eq_ignore_ascii_case("resumed")
                                {
                                    established = true;
                                }
                                if event_type.eq_ignore_ascii_case("message_create")
                                    && let Err(error) = self.forward_dispatch(&payload).await
                                {
                                    return Err(error);
                                }
                            }
                            Some(1) => {
                                // Sunucu istedi: hemen Heartbeat.
                                conn.send(&serde_json::to_string(&json!({
                                    "op": 1, "d": state.last_seq
                                }))?)
                                .await?;
                            }
                            Some(11) => { /* Heartbeat ACK */ }
                            Some(7) => {
                                warn!("discord gateway Reconnect istedi (op 7); RESUME denenecek");
                                return Ok(SessionOutcome {
                                    exit: SessionExit::Reconnect,
                                    established,
                                });
                            }
                            Some(9) => {
                                let resumable =
                                    payload.get("d").and_then(Value::as_bool).unwrap_or(false);
                                warn!(
                                    resumable,
                                    "discord gateway oturum geçersiz (op 9)"
                                );
                                return Ok(SessionOutcome {
                                    exit: SessionExit::InvalidSession { resumable },
                                    established,
                                });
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

    /// Gateway döngüsü: bağlan → oturum → düşerse Resume/Identify + backoff.
    ///
    /// Oturum `READY`/`RESUMED` ile kurulursa backoff sayacı sıfırlanır;
    /// resume edilemez oturumda (`op 9 d=false`) state sıfırlanır ve taze
    /// `Identify` ile devam edilir. Gecikmeler [`ReconnectPolicy`] ile
    /// `min(tavan, taban * 2^(deneme-1))` biçiminde büyür.
    pub async fn run(&self, cancel: CancellationToken) -> Result<(), GatewayError> {
        let mut state = GatewaySessionState::default();
        let mut attempts: u32 = 0;
        loop {
            if cancel.is_cancelled() {
                return Ok(());
            }
            let conn = match self.connector.connect().await {
                Ok(conn) => conn,
                Err(error) => {
                    warn!(error = %error, attempts, "discord gateway bağlanamadı");
                    attempts = attempts.saturating_add(1);
                    if self.attempts_exhausted(attempts) {
                        return Err(GatewayError::Other(format!(
                            "discord gateway yeniden bağlanma deneme sınırı aşıldı ({attempts})"
                        )));
                    }
                    if !self.wait_backoff(attempts, &cancel).await {
                        return Ok(());
                    }
                    continue;
                }
            };

            let outcome =
                match self
                    .run_session_stateful(Arc::clone(&conn), cancel.clone(), &mut state)
                    .await
                {
                    Ok(outcome) => outcome,
                    Err(error) => {
                        // Transport hatasında state korunur: yeni bağlantıda
                        // RESUME denemesi meşrudur (Discord resume sözleşmesi).
                        warn!(error = %error, "discord gateway oturumu hata ile bitti");
                        SessionOutcome {
                            exit: SessionExit::Dropped,
                            established: false,
                        }
                    }
                };

            match outcome.exit {
                SessionExit::Cancelled => return Ok(()),
                SessionExit::InvalidSession { resumable: false } => {
                    // Resume edilemez: oturum state'i tamamen sıfırlanır.
                    state = GatewaySessionState::default();
                }
                _ => {}
            }
            if outcome.established {
                attempts = 0;
            } else {
                attempts = attempts.saturating_add(1);
            }
            if self.attempts_exhausted(attempts) {
                return Err(GatewayError::Other(format!(
                    "discord gateway yeniden bağlanma deneme sınırı aşıldı ({attempts})"
                )));
            }
            if !self.wait_backoff(attempts, &cancel).await {
                return Ok(());
            }
        }
    }

    fn attempts_exhausted(&self, attempts: u32) -> bool {
        self.policy
            .max_attempts
            .is_some_and(|max| attempts >= max)
    }

    /// Backoff beklemesi (iptal duyarlı). `false`: iptal — döngü biter.
    async fn wait_backoff(&self, attempts: u32, cancel: &CancellationToken) -> bool {
        let delay = self.policy.delay_for(attempts);
        tokio::select! {
            _ = cancel.cancelled() => false,
            _ = tokio::time::sleep(Duration::from_millis(delay)) => true,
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
    use std::collections::VecDeque;
    use std::sync::Mutex;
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
            reconnect_base_ms: None,
            reconnect_max_ms: None,
            reconnect_max_attempts: None,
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

    // --- Phase 4/J: Resume / yeniden bağlanma testleri ----------------------

    /// Ardışık sahte bağlantı veren bağlayıcı: yeniden bağlanma döngüsü her
    /// denemede listeden sıradaki sahte bağlantıyı alır (eşler testte kalır).
    struct MockConnector {
        conns: Mutex<VecDeque<Arc<dyn crate::ws::WsChannel>>>,
    }

    impl MockConnector {
        fn new(conns: Vec<Arc<dyn crate::ws::WsChannel>>) -> Self {
            Self {
                conns: Mutex::new(conns.into_iter().collect()),
            }
        }
    }

    #[async_trait::async_trait]
    impl WsConnector for MockConnector {
        async fn connect(&self) -> Result<Arc<dyn crate::ws::WsChannel>, GatewayError> {
            self.conns
                .lock()
                .unwrap()
                .pop_front()
                .ok_or_else(|| GatewayError::Network("sahte bağlayıcı tükendi".into()))
        }
    }

    fn fast_policy() -> ReconnectPolicy {
        ReconnectPolicy {
            base_ms: 1,
            max_ms: 8,
            max_attempts: None,
        }
    }

    /// 1-tabanlı deneme → ms gecikmesi serisi deterministiktir (jitter yok).
    #[test]
    fn reconnect_backoff_series_is_deterministic() {
        let policy = ReconnectPolicy::DEFAULT;
        assert_eq!(policy.delay_for(1), 1_000);
        assert_eq!(policy.delay_for(2), 2_000);
        assert_eq!(policy.delay_for(3), 4_000);
        assert_eq!(policy.delay_for(4), 8_000);
        assert_eq!(policy.delay_for(5), 16_000);
        assert_eq!(policy.delay_for(6), 30_000, "tavanda kalır");
        assert_eq!(policy.delay_for(100), 30_000);

        // Küçük taban: tavana kadar katlanır; taşma tavana takılır.
        let tiny = ReconnectPolicy::new(1, 10);
        assert_eq!(tiny.delay_for(1), 1);
        assert_eq!(tiny.delay_for(4), 8);
        assert_eq!(tiny.delay_for(5), 10);
        let huge = ReconnectPolicy::new(u64::MAX / 2, 5);
        assert_eq!(huge.delay_for(3), 5, "saturating çarpma tavana takılır");
    }

    /// op 7 Reconnect sonrası yeni bağlantıda op 6 RESUME gönderilir
    /// (token + session-id + son sequence); RESUMED sonrası replay akar.
    #[tokio::test]
    async fn reconnect_op7_resumes_with_tracked_sequence() {
        let (conn1, peer1) = crate::ws::MockWsChannel::pair();
        let (conn2, peer2) = crate::ws::MockWsChannel::pair();
        let connector: Arc<dyn WsConnector> = Arc::new(MockConnector::new(vec![
            Arc::new(conn1),
            Arc::new(conn2),
        ]));
        let (tx, mut rx) = tokio::sync::mpsc::channel(8);
        let gateway = DiscordGateway::with_connector(connector, "BOT-TOKEN", 33_792, tx)
            .with_policy(fast_policy());

        let cancel = CancellationToken::new();
        let runner = {
            let cancel = cancel.clone();
            tokio::spawn(async move { gateway.run(cancel).await })
        };

        // --- Oturum 1: Hello → Identify → READY → mesaj → op 7.
        peer1
            .push(&json!({ "op": 10, "d": { "heartbeat_interval": 41_250 } }).to_string())
            .await;
        let sent = tokio::time::timeout(Duration::from_secs(2), peer1.recv_sent())
            .await
            .expect("Identify beklenir")
            .unwrap();
        assert_eq!(serde_json::from_str::<Value>(&sent).unwrap()["op"], json!(2));
        peer1
            .push(
                &json!({ "op": 0, "s": 3, "t": "READY", "d": { "session_id": "sess-9" } })
                    .to_string(),
            )
            .await;
        peer1
            .push(
                &json!({
                    "op": 0, "s": 4, "t": "MESSAGE_CREATE",
                    "d": { "id": "1", "channel_id": "ch",
                           "author": { "id": "u", "bot": false }, "content": "ilk" }
                })
                .to_string(),
            )
            .await;
        let first = tokio::time::timeout(Duration::from_secs(2), rx.recv())
            .await
            .expect("ilk mesaj akmalı")
            .unwrap();
        assert_eq!(first.text, "ilk");
        peer1.push(&json!({ "op": 7 }).to_string()).await;

        // --- Oturum 2: Hello → RESUME(token, sess-9, seq=4) → RESUMED → mesaj.
        peer2
            .push(&json!({ "op": 10, "d": { "heartbeat_interval": 41_250 } }).to_string())
            .await;
        let sent = tokio::time::timeout(Duration::from_secs(2), peer2.recv_sent())
            .await
            .expect("RESUME beklenir")
            .unwrap();
        let resume: Value = serde_json::from_str(&sent).unwrap();
        assert_eq!(resume["op"], json!(6));
        assert_eq!(resume["d"]["token"], json!("BOT-TOKEN"));
        assert_eq!(resume["d"]["session_id"], json!("sess-9"));
        assert_eq!(resume["d"]["seq"], json!(4));
        peer2
            .push(&json!({ "op": 0, "s": 5, "t": "RESUMED", "d": {} }).to_string())
            .await;
        peer2
            .push(
                &json!({
                    "op": 0, "s": 6, "t": "MESSAGE_CREATE",
                    "d": { "id": "2", "channel_id": "ch",
                           "author": { "id": "u", "bot": false }, "content": "replay" }
                })
                .to_string(),
            )
            .await;
        let second = tokio::time::timeout(Duration::from_secs(2), rx.recv())
            .await
            .expect("replay mesajı akmalı")
            .unwrap();
        assert_eq!(second.text, "replay");

        cancel.cancel();
        let result = tokio::time::timeout(Duration::from_secs(2), runner)
            .await
            .expect("run iptalde bitmeli")
            .unwrap();
        assert!(result.is_ok());
    }

    /// op 9 (d=false): resume edilemez — state sıfırlanır, taze Identify.
    #[tokio::test]
    async fn invalid_session_non_resumable_falls_back_to_identify() {
        let (conn1, peer1) = crate::ws::MockWsChannel::pair();
        let (conn2, peer2) = crate::ws::MockWsChannel::pair();
        let connector: Arc<dyn WsConnector> = Arc::new(MockConnector::new(vec![
            Arc::new(conn1),
            Arc::new(conn2),
        ]));
        let (tx, _rx) = tokio::sync::mpsc::channel(8);
        let gateway = DiscordGateway::with_connector(connector, "BOT-TOKEN", 33_792, tx)
            .with_policy(fast_policy());

        let cancel = CancellationToken::new();
        let runner = {
            let cancel = cancel.clone();
            tokio::spawn(async move { gateway.run(cancel).await })
        };

        peer1
            .push(&json!({ "op": 10, "d": { "heartbeat_interval": 41_250 } }).to_string())
            .await;
        let _identify = tokio::time::timeout(Duration::from_secs(2), peer1.recv_sent())
            .await
            .expect("Identify beklenir")
            .unwrap();
        peer1
            .push(&json!({ "op": 9, "d": false }).to_string())
            .await;

        peer2
            .push(&json!({ "op": 10, "d": { "heartbeat_interval": 41_250 } }).to_string())
            .await;
        let sent = tokio::time::timeout(Duration::from_secs(2), peer2.recv_sent())
            .await
            .expect("taze Identify beklenir")
            .unwrap();
        assert_eq!(serde_json::from_str::<Value>(&sent).unwrap()["op"], json!(2));

        cancel.cancel();
        tokio::time::timeout(Duration::from_secs(2), runner)
            .await
            .expect("run iptalde bitmeli")
            .unwrap()
            .unwrap_or_else(|err| panic!("temiz kapanış beklenirdi: {err}"));
    }

    /// op 9 (d=true): resume izinli — state korunur, RESUME gönderilir.
    #[tokio::test]
    async fn invalid_session_resumable_keeps_state_for_resume() {
        let (conn1, peer1) = crate::ws::MockWsChannel::pair();
        let (conn2, peer2) = crate::ws::MockWsChannel::pair();
        let connector: Arc<dyn WsConnector> = Arc::new(MockConnector::new(vec![
            Arc::new(conn1),
            Arc::new(conn2),
        ]));
        let (tx, _rx) = tokio::sync::mpsc::channel(8);
        let gateway = DiscordGateway::with_connector(connector, "BOT-TOKEN", 33_792, tx)
            .with_policy(fast_policy());

        let cancel = CancellationToken::new();
        let runner = {
            let cancel = cancel.clone();
            tokio::spawn(async move { gateway.run(cancel).await })
        };

        peer1
            .push(&json!({ "op": 10, "d": { "heartbeat_interval": 41_250 } }).to_string())
            .await;
        let _identify = tokio::time::timeout(Duration::from_secs(2), peer1.recv_sent())
            .await
            .expect("Identify beklenir")
            .unwrap();
        peer1
            .push(
                &json!({ "op": 0, "s": 8, "t": "READY", "d": { "session_id": "sess-1" } })
                    .to_string(),
            )
            .await;
        peer1.push(&json!({ "op": 9, "d": true }).to_string()).await;

        peer2
            .push(&json!({ "op": 10, "d": { "heartbeat_interval": 41_250 } }).to_string())
            .await;
        let sent = tokio::time::timeout(Duration::from_secs(2), peer2.recv_sent())
            .await
            .expect("RESUME beklenir")
            .unwrap();
        let resume: Value = serde_json::from_str(&sent).unwrap();
        assert_eq!(resume["op"], json!(6));
        assert_eq!(resume["d"]["session_id"], json!("sess-1"));
        assert_eq!(resume["d"]["seq"], json!(8));

        cancel.cancel();
        tokio::time::timeout(Duration::from_secs(2), runner)
            .await
            .expect("run iptalde bitmeli")
            .unwrap()
            .unwrap_or_else(|err| panic!("temiz kapanış beklenirdi: {err}"));
    }

    /// Heartbeat ACK gözcüsü: 2 interval boyunca hiçbir sunucu trafiği
    /// gelmezse oturum Dropped sayılır ve deneme sınırıyla adapter durur.
    #[tokio::test]
    async fn heartbeat_ack_watchdog_drops_stale_connection() {
        let (conn1, peer1) = crate::ws::MockWsChannel::pair();
        let connector: Arc<dyn WsConnector> = Arc::new(MockConnector::new(vec![Arc::new(conn1)]));
        let (tx, _rx) = tokio::sync::mpsc::channel(8);
        // max_attempts=1: ilk düşüşte döngü hatayla biter (test kısa kalır).
        let gateway = DiscordGateway::with_connector(connector, "BOT-TOKEN", 33_792, tx)
            .with_policy(ReconnectPolicy {
                base_ms: 1,
                max_ms: 1,
                max_attempts: Some(1),
            });

        let cancel = CancellationToken::new();
        let runner = {
            let cancel = cancel.clone();
            tokio::spawn(async move { gateway.run(cancel).await })
        };

        peer1
            .push(
                &json!({ "op": 10, "d": { "heartbeat_interval": 1_000 } }).to_string(),
            )
            .await;
        let _identify = tokio::time::timeout(Duration::from_secs(2), peer1.recv_sent())
            .await
            .expect("Identify beklenir")
            .unwrap();
        // Artık hiçbir trafik göndermiyoruz: gözcü ~2 sn'de Dropped kararını
        // verir, yeniden bağlanma bağlayıcıyı tüketir ve sınır aşılır.
        let result = tokio::time::timeout(Duration::from_secs(8), runner)
            .await
            .expect("gözcü oturumu düşürmeli")
            .unwrap();
        assert!(
            result
                .unwrap_err()
                .to_string()
                .contains("deneme sınırı"),
            "sınır aşımı hatası beklenirdi"
        );
    }
}
