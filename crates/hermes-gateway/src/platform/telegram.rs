//! Telegram platform adapter'ı (Bot API; feature `telegram`).
//!
//! Referans: base-hermes `plugins/platforms/telegram` davranışı — webhook ve
//! long-poll iki gelen yolu; giden `sendMessage`. SDK yok: istemci elle
//! `reqwest` + serde ile yazılır (`getUpdates` long-poll, `sendMessage`).
//!
//! * Gelen yolu 1 — **webhook**: [`TelegramWebhook`] (`X-Telegram-Bot-Api-
//!   Secret-Token` doğrulamalı) adapter'ın kendi push arabelleğine yazar.
//! * Gelen yolu 2 — **long-poll**: [`TelegramLongPoll`] `getUpdates`'i
//!   `timeout` parametresiyle bekletir, `offset`'i ilerletir ve normalize
//!   edilen update'leri aynı arabelleğe yazar.
//! * Giden: [`crate::sender::telegram::TelegramSender`] +
//!   [`crate::reliable::ReliableOutboundSender`] (rate limit + retry).

use std::sync::Arc;

use async_trait::async_trait;
use serde::Deserialize;
use serde_json::Value;
use tokio_util::sync::CancellationToken;
use tracing::warn;

use crate::adapter::{InboundSource, PushInboundSource};
use crate::error::GatewayError;
use crate::inbound::TelegramWebhook;
use crate::platform::{PlatformAdapter, default_bucket};
use crate::rate_limit::TokenBucket;
use crate::reliable::ReliableOutboundSender;
use crate::sender::telegram::TelegramSender;
use crate::sender::{OutboundSender, default_http_client, error_from_response, retry_after_header};

/// Varsayılan Bot API kökü (göndericiyle aynı sabit).
const DEFAULT_BASE_URL: &str = "https://api.telegram.org";

/// Telegram adapter yapılandırması (env/config'den serde ile kurulur).
#[derive(Debug, Clone, Deserialize)]
pub struct TelegramConfig {
    /// Bot token (zorunlu).
    pub bot_token: String,
    /// API kökü (self-hosted api gateway için; `None` → resmi kök).
    #[serde(default)]
    pub api_base: Option<String>,
    /// Webhook secret (`X-Telegram-Bot-Api-Secret-Token`); `None` → doğrulama
    /// kapalı (yalnız test ortamları için; üretimde secret ZORUNLUDUR).
    #[serde(default)]
    pub webhook_secret: Option<String>,
    /// Long-poll `getUpdates` `timeout` parametresi (saniye).
    #[serde(default = "default_poll_timeout")]
    pub poll_timeout_secs: u64,
    /// Long-poll döngüsünü etkinleştirir (`run_inbound` gerçek iş yapar).
    #[serde(default)]
    pub long_poll: bool,
    /// Rate limit bucket kapasitesi (varsayılan: platform tablosu).
    #[serde(default)]
    pub capacity: Option<u32>,
    /// Rate limit ortalama hızı — dakikada mesaj (varsayılan: platform tablosu).
    #[serde(default)]
    pub per_minute: Option<f64>,
}

/// Long-poll varsayılan bekleme süresi (Telegram 50 sn tavan; muhafazakâr 25).
fn default_poll_timeout() -> u64 {
    25
}

/// Telegram long-poll kaynağı: `getUpdates` döngüsü.
pub struct TelegramLongPoll {
    http: reqwest::Client,
    /// `{api_base}/bot{token}` — metot adı eklenerek istek URL'si kurulur.
    api_root: String,
    poll_timeout_secs: u64,
    /// Sonraki `getUpdates.offset` (son update_id + 1; 0 = baştan).
    offset: std::sync::Mutex<i64>,
    /// Normalize edilen update'lerin yazıldığı arabellek.
    sink: tokio::sync::mpsc::Sender<crate::message::IncomingMessage>,
}

impl std::fmt::Debug for TelegramLongPoll {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TelegramLongPoll")
            .field("api_root", &self.api_root)
            .field("poll_timeout_secs", &self.poll_timeout_secs)
            .finish_non_exhaustive()
    }
}

impl TelegramLongPoll {
    /// Yeni long-poll döngüsü; `sink` adapter'ın push arabelleğidir.
    #[must_use]
    pub fn new(
        http: reqwest::Client,
        bot_token: impl Into<String>,
        api_base: Option<String>,
        poll_timeout_secs: u64,
        sink: tokio::sync::mpsc::Sender<crate::message::IncomingMessage>,
    ) -> Self {
        let base = api_base.unwrap_or_else(|| DEFAULT_BASE_URL.to_owned());
        Self {
            http,
            api_root: format!("{}/bot{}", base.trim_end_matches('/'), bot_token.into()),
            poll_timeout_secs,
            offset: std::sync::Mutex::new(0),
            sink,
        }
    }

    /// Tek `getUpdates` çağrısı: normalize edilen mesajları sink'e yazar;
    /// bu turda gelen update_id sayısını döndürür.
    ///
    /// # Hatalar
    /// HTTP/transport/serileştirme hataları aynen yükselir (döngü katmanı
    /// warn + backoff ile aşar).
    async fn fetch_once(&self) -> Result<usize, GatewayError> {
        let offset = match self.offset.lock() {
            Ok(guard) => *guard,
            Err(_) => return Err(GatewayError::Other("offset mutex zehirlendi".into())),
        };
        let mut url = format!(
            "{}/getUpdates?timeout={}",
            self.api_root, self.poll_timeout_secs
        );
        if offset > 0 {
            url.push_str(&format!("&offset={offset}"));
        }

        let response = self
            .http
            .get(&url)
            .send()
            .await
            .map_err(|err| GatewayError::Network(err.to_string()))?;
        let status = response.status().as_u16();
        let retry_after = retry_after_header(&response);
        let body = response
            .text()
            .await
            .map_err(|err| GatewayError::Network(err.to_string()))?;
        if status != 200 {
            return Err(error_from_response(status, retry_after.as_deref(), body));
        }

        let payload: Value = serde_json::from_str(&body)?;
        if payload.get("ok").and_then(Value::as_bool) != Some(true) {
            return Err(GatewayError::Http {
                status,
                message: "getUpdates ok=false".into(),
            });
        }
        let empty = Vec::new();
        let updates = payload
            .get("result")
            .and_then(Value::as_array)
            .unwrap_or(&empty);

        let mut delivered = 0usize;
        let mut max_update_id = offset.saturating_sub(1);
        for update in updates {
            if let Some(update_id) = update.get("update_id").and_then(Value::as_i64) {
                max_update_id = max_update_id.max(update_id);
            }
            match crate::payload::telegram::parse(update) {
                Ok(Some(message)) => {
                    delivered += 1;
                    // Sink kapandıysa döngü katmanı biter; hata yayılır.
                    self.sink
                        .send(message)
                        .await
                        .map_err(|_| GatewayError::Other("inbound kuyruğu kapandı".into()))?;
                }
                Ok(None) => {}
                Err(error) => {
                    // Bozuk tek update kanalı öldürmez (Telegram hatasız
                    // update'leri bir daha göndermez; offset ilerler).
                    warn!(error = %error, "telegram update normalize edilemedi; atlandı");
                }
            }
        }
        if let Ok(mut guard) = self.offset.lock() {
            // Sonraki tur: son update_id + 1 (işlenenler bir daha gelmez).
            *guard = max_update_id.saturating_add(1);
        }
        Ok(delivered)
    }

    /// Long-poll döngüsü: `cancel` sinyaline dek her turda [`Self::fetch_once`].
    ///
    /// Transport hataları `warn` + 1 sn backoff ile aşılır; sink kapandıysa
    /// temiz biter ([`Ok(())`]).
    pub async fn run(&self, cancel: CancellationToken) -> Result<(), GatewayError> {
        loop {
            tokio::select! {
                _ = cancel.cancelled() => return Ok(()),
                polled = self.fetch_once() => match polled {
                    Ok(_) => {}
                    Err(error) => {
                        warn!(error = %error, "telegram long-poll hatası; 1 sn sonra yeniden");
                        tokio::select! {
                            _ = cancel.cancelled() => return Ok(()),
                            _ = tokio::time::sleep(std::time::Duration::from_secs(1)) => {}
                        }
                    }
                }
            }
        }
    }
}

/// Telegram adapter: webhook + long-poll + reliable gönderici.
pub struct TelegramAdapter {
    source: Arc<PushInboundSource>,
    webhook: TelegramWebhook,
    long_poll: Option<TelegramLongPoll>,
    sender: Arc<ReliableOutboundSender>,
}

impl std::fmt::Debug for TelegramAdapter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TelegramAdapter")
            .field("channel", &"telegram")
            .field("long_poll", &self.long_poll.is_some())
            .finish()
    }
}

impl TelegramAdapter {
    /// Yapılandırmadan kurar (varsayılan HTTP istemcisi).
    ///
    /// # Hatalar
    /// [`GatewayError::Config`] — token boşsa.
    pub fn new(config: TelegramConfig) -> Result<Self, GatewayError> {
        Self::with_parts(config, default_http_client())
    }

    /// HTTP istemcisi dışarıdan verilir (testler: wiremock uçlu istemci).
    ///
    /// # Hatalar
    /// [`GatewayError::Config`] — token boşsa.
    pub fn with_parts(config: TelegramConfig, http: reqwest::Client) -> Result<Self, GatewayError> {
        if config.bot_token.trim().is_empty() {
            return Err(GatewayError::Config("bot_token boş".into()));
        }
        let source = Arc::new(PushInboundSource::new("telegram", 64));
        let webhook = TelegramWebhook::new(Arc::clone(&source), config.webhook_secret.clone());
        let long_poll = config.long_poll.then(|| {
            TelegramLongPoll::new(
                http.clone(),
                config.bot_token.clone(),
                config.api_base.clone(),
                config.poll_timeout_secs,
                source.sender(),
            )
        });
        let transport = TelegramSender::with_base_url_and_client(
            config.bot_token,
            config
                .api_base
                .unwrap_or_else(|| DEFAULT_BASE_URL.to_owned()),
            http,
        );
        let default = default_bucket("telegram");
        let bucket = TokenBucket::new(
            config.capacity.unwrap_or(default.capacity() as u32),
            config.per_minute.unwrap_or(default.per_minute()),
        );
        let sender = Arc::new(ReliableOutboundSender::new(
            Arc::new(transport),
            bucket,
            crate::delivery::RetryPolicy::default(),
        ));
        Ok(Self {
            source,
            webhook,
            long_poll,
            sender,
        })
    }

    /// Long-poll döngüsü: `config.long_poll = false` ise anında döner
    /// (push-yalnız kurulum); [`crate::platform::spawn_inbound_pumps`] trait
    /// üzerinden çağırır.
    pub async fn run_long_poll(&self, cancel: CancellationToken) -> Result<(), GatewayError> {
        match &self.long_poll {
            Some(poll) => poll.run(cancel).await,
            None => Ok(()),
        }
    }
}

#[async_trait]
impl PlatformAdapter for TelegramAdapter {
    fn channel(&self) -> &str {
        "telegram"
    }

    fn webhook(&self) -> Option<&dyn crate::inbound::WebhookReceiver> {
        Some(&self.webhook)
    }

    fn source(&self) -> Option<Arc<dyn InboundSource>> {
        Some(self.source.clone())
    }

    fn sender(&self) -> Arc<dyn OutboundSender> {
        self.sender.clone()
    }

    async fn run_inbound(&self, cancel: CancellationToken) -> Result<(), GatewayError> {
        self.run_long_poll(cancel).await
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use crate::inbound::WebhookReceiver;
    use crate::message::IncomingMessage;
    use serde_json::json;
    use wiremock::matchers::{body_partial_json, method, query_param};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    fn config(api_base: String) -> TelegramConfig {
        TelegramConfig {
            bot_token: "TEST-TOKEN".into(),
            api_base: Some(api_base),
            webhook_secret: None,
            poll_timeout_secs: 0,
            long_poll: true,
            capacity: None,
            per_minute: None,
        }
    }

    fn update(id: i64, text: &str) -> Value {
        json!({
            "update_id": id,
            "message": {
                "message_id": id,
                "from": { "id": 42, "first_name": "Ayşe" },
                "chat": { "id": 42, "type": "private" },
                "text": text
            }
        })
    }

    #[tokio::test]
    async fn long_poll_fetches_updates_advances_offset_and_normalizes() {
        let server = MockServer::start().await;
        // OFFSET'LI mock ÖNCE mount edilir: ikinci turun isteği (offset=12)
        // burada yakalanır; offset'siz ilk tur bu mock'ı atlar ve sıradaki
        // kayda düşer (wiremock ilk eşleşen kaydı seçer).
        Mock::given(method("GET"))
            .and(query_param("offset", "12"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "ok": true, "result": []
            })))
            .expect(1)
            .mount(&server)
            .await;
        // İlk tur: offset parametresiz, iki update döner.
        Mock::given(method("GET"))
            .and(query_param("timeout", "0"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "ok": true,
                "result": [update(10, "bir"), update(11, "iki")]
            })))
            .expect(1)
            .mount(&server)
            .await;

        let (tx, mut rx) = tokio::sync::mpsc::channel(8);
        let poll = TelegramLongPoll::new(
            default_http_client(),
            "TEST-TOKEN",
            Some(server.uri()),
            0,
            tx,
        );

        assert_eq!(poll.fetch_once().await.unwrap(), 2);
        let first: IncomingMessage = rx.recv().await.unwrap();
        assert_eq!(first.text, "bir");
        assert_eq!(first.channel, "telegram");
        assert_eq!(first.chat_id, "42");
        assert_eq!(first.id.as_deref(), Some("10"));

        let second = rx.recv().await.unwrap();
        assert_eq!(second.text, "iki");

        assert_eq!(poll.fetch_once().await.unwrap(), 0);
        // Boş sonuç: mesaj yok.
        assert!(rx.try_recv().is_err());
    }

    #[tokio::test]
    async fn long_poll_survives_http_errors_until_cancel() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(500).set_body_string("kapalı"))
            .mount(&server)
            .await;

        let (tx, _rx) = tokio::sync::mpsc::channel(8);
        let poll = TelegramLongPoll::new(
            default_http_client(),
            "TEST-TOKEN",
            Some(server.uri()),
            0,
            tx,
        );

        let cancel = CancellationToken::new();
        let task = {
            let cancel = cancel.clone();
            tokio::spawn(async move {
                // 500 → warn + 1 sn backoff; 1.2 sn sonra cancel → Ok(()).
                let _ =
                    tokio::time::timeout(std::time::Duration::from_millis(1_500), poll.run(cancel))
                        .await;
            })
        };
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        cancel.cancel();
        task.await.unwrap();
    }

    #[tokio::test]
    async fn adapter_requires_non_empty_token() {
        let config = TelegramConfig {
            bot_token: String::new(),
            api_base: None,
            webhook_secret: None,
            poll_timeout_secs: 0,
            long_poll: false,
            capacity: None,
            per_minute: None,
        };
        let error = TelegramAdapter::new(config).unwrap_err();
        assert!(matches!(error, GatewayError::Config(_)));
    }

    #[tokio::test]
    async fn adapter_webhook_writes_into_shared_source_and_send_goes_through_reliable() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(body_partial_json(
                json!({ "chat_id": "42", "text": "selam" }),
            ))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "ok": true, "result": { "message_id": 99 }
            })))
            .expect(1)
            .mount(&server)
            .await;

        let adapter = TelegramAdapter::new(config(server.uri())).expect("config geçerli");
        assert_eq!(adapter.channel(), "telegram");

        // Webhook → normalize → paylaşılan arabellek.
        let response = adapter
            .webhook
            .handle(crate::inbound::WebhookRequest {
                method: "POST".into(),
                path: "/hooks/telegram".into(),
                headers: vec![],
                body: serde_json::to_vec(&json!({
                    "update_id": 5,
                    "message": {
                        "message_id": 7,
                        "from": { "id": 42 },
                        "chat": { "id": 42 },
                        "text": "webhook selamı"
                    }
                }))
                .unwrap(),
                query: None,
            })
            .await
            .unwrap();
        assert_eq!(response.status, 200);

        let source = adapter.source().unwrap();
        let mut subscription = source.subscribe().expect("abonelik");
        let incoming = subscription.recv().await.unwrap();
        assert_eq!(incoming.text, "webhook selamı");

        // Giden: reliable sarmalı gönderici, makbuz Telegram message_id.
        let receipt = adapter
            .sender()
            .send(crate::message::OutgoingMessage::new(
                "telegram", "42", "selam",
            ))
            .await
            .unwrap();
        assert_eq!(receipt.message_id.as_deref(), Some("99"));
    }
}
