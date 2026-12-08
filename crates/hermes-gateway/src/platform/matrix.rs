//! Matrix platform adapter'ı (Client-Server API; feature `matrix`).
//!
//! Referans: base-hermes `plugins/platforms/matrix` davranışı — homeserver
//! `/sync` long-poll ile gelen, `PUT .../send/m.room.message/{txn}` ile giden.
//! SDK yok: istemci elle `reqwest` + serde ile yazılır.
//!
//! * **Gelen:** [`MatrixSync`] — `GET /_matrix/client/v3/sync?timeout=…&since=…`
//!   (`Bearer {access_token}`); `rooms.join.*.timeline.events` içindeki
//!   `m.room.message` event'leri normalize edilir; `sender == own_user_id`
//!   **echo filtresiyle** atlanır (kendine yanıt döngüsü engeli). Bozuk tek
//!   event döngüyü öldürmez (warn + skip).
//! * **Giden:** [`MatrixSender`] — event gönderimi; `reply_to` varsa
//!   `m.relates_to/m.in_reply_to` rich-reply zarfı eklenir.
//! * Oda kimlikleri (`!room:host`) URL path segmentine yüzde-kodlanır.

use std::sync::Arc;

use async_trait::async_trait;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;
use tracing::warn;
use uuid::Uuid;

use crate::adapter::{InboundSource, PushInboundSource};
use crate::error::GatewayError;
use crate::inbound::WebhookReceiver;
use crate::message::OutgoingMessage;
use crate::platform::{PlatformAdapter, default_bucket};
use crate::rate_limit::TokenBucket;
use crate::reliable::ReliableOutboundSender;
use crate::sender::{DeliveryReceipt, OutboundSender, default_http_client};
use crate::util::now_unix_ms;

/// Varsayılan sync long-poll süresi (homeserver tavanı ~30 s).
const DEFAULT_SYNC_TIMEOUT_MS: u64 = 30_000;

/// Matrix adapter yapılandırması.
#[derive(Debug, Clone, Deserialize)]
pub struct MatrixConfig {
    /// Homeserver kökü (ör. `https://matrix.example.org`).
    pub homeserver_url: String,
    /// Erişim jetonu (zorunlu; bot hesabının jetonu).
    pub access_token: String,
    /// Bot'un kendi MXID'i (`@bot:host`) — echo filtresi için.
    pub own_user_id: String,
    /// Sync long-poll süresi (ms).
    #[serde(default = "default_sync_timeout")]
    pub sync_timeout_ms: u64,
    /// Rate limit bucket kapasitesi (varsayılan: platform tablosu).
    #[serde(default)]
    pub capacity: Option<u32>,
    /// Rate limit ortalama hızı — dakikada mesaj (varsayılan: platform tablosu).
    #[serde(default)]
    pub per_minute: Option<f64>,
}

fn default_sync_timeout() -> u64 {
    DEFAULT_SYNC_TIMEOUT_MS
}

/// URL path segmenti yüzde-kodlama (Matrix oda/event kimlikleri için).
///
/// Korunanlar: unreserved karakterler (`A-Za-z0-9-._~`); geri kalan her bayt
/// `%XX` olur (`!` → `%21`, `:` → `%3A`).
#[must_use]
pub fn encode_path_segment(segment: &str) -> String {
    let mut encoded = String::with_capacity(segment.len());
    for byte in segment.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            encoded.push(char::from(byte));
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }
    encoded
}

/// Matrix `/sync` long-poll döngüsü.
pub struct MatrixSync {
    http: reqwest::Client,
    homeserver: String,
    access_token: String,
    own_user_id: String,
    sync_timeout_ms: u64,
    next_batch: std::sync::Mutex<Option<String>>,
    sink: tokio::sync::mpsc::Sender<crate::message::IncomingMessage>,
}

impl std::fmt::Debug for MatrixSync {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MatrixSync")
            .field("homeserver", &self.homeserver)
            .finish_non_exhaustive()
    }
}

impl MatrixSync {
    /// Yeni sync döngüsü; `sink` adapter'ın push arabelleğidir.
    #[must_use]
    pub fn new(
        http: reqwest::Client,
        config: MatrixConfig,
        sink: tokio::sync::mpsc::Sender<crate::message::IncomingMessage>,
    ) -> Self {
        Self {
            http,
            homeserver: config.homeserver_url.trim_end_matches('/').to_owned(),
            access_token: config.access_token,
            own_user_id: config.own_user_id,
            sync_timeout_ms: config.sync_timeout_ms,
            next_batch: std::sync::Mutex::new(None),
            sink,
        }
    }

    /// Tek sync çağrısı: yeni mesajları sink'e yazar, işlenen event sayısını
    /// döndürür. `next_batch` başarıyla güncellenir.
    ///
    /// # Hatalar
    /// HTTP/transport/serileştirme hataları yükselir (döngü katmanı warn +
    /// backoff ile aşar).
    async fn sync_once(&self) -> Result<usize, GatewayError> {
        let since = match self.next_batch.lock() {
            Ok(guard) => guard.clone(),
            Err(_) => return Err(GatewayError::Other("next_batch mutex zehirlendi".into())),
        };
        let mut url = format!(
            "{}/_matrix/client/v3/sync?timeout={}",
            self.homeserver, self.sync_timeout_ms
        );
        if let Some(since) = since {
            url.push_str(&format!("&since={since}"));
        }

        let response = self
            .http
            .get(&url)
            .bearer_auth(&self.access_token)
            .send()
            .await
            .map_err(|err| GatewayError::Network(err.to_string()))?;
        let status = response.status().as_u16();
        let body = response
            .text()
            .await
            .map_err(|err| GatewayError::Network(err.to_string()))?;
        if !(200..300).contains(&status) {
            return Err(GatewayError::Http {
                status,
                message: body.chars().take(300).collect(),
            });
        }
        let payload: Value = serde_json::from_str(&body)?;

        let mut delivered = 0usize;
        if let Some(joined_rooms) = payload.pointer("/rooms/join").and_then(Value::as_object) {
            for (room_id, room) in joined_rooms {
                for event in room
                    .pointer("/timeline/events")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                {
                    // Echo filtresi: kendi gönderdiklerimiz normalize edilmez.
                    let sender = event.get("sender").and_then(Value::as_str).unwrap_or("");
                    if sender == self.own_user_id {
                        continue;
                    }
                    // `/sync` yanıtlarındaki event'ler room_id TAŞIMAZ (oda
                    // haritanın anahtarıdır); parser'ın sözleşmesi için enjekte
                    // edilir. Klon maliyeti kabul edilir: event başına bir kez.
                    let mut event = event.clone();
                    event["room_id"] = Value::String(room_id.clone());
                    match crate::payload::matrix::parse(&event) {
                        Ok(Some(message)) => {
                            delivered += 1;
                            self.sink.send(message).await.map_err(|_| {
                                GatewayError::Other("inbound kuyruğu kapandı".into())
                            })?;
                        }
                        Ok(None) => {}
                        Err(error) => {
                            warn!(error = %error, "matrix event normalize edilemedi; atlandı");
                        }
                    }
                }
            }
        }
        if let Some(next_batch) = payload.get("next_batch").and_then(Value::as_str) {
            if let Ok(mut guard) = self.next_batch.lock() {
                *guard = Some(next_batch.to_owned());
            }
        }
        Ok(delivered)
    }

    /// Sync long-poll döngüsü: `cancel` sinyaline dek her turda
    /// [`Self::sync_once`]; hata → warn + 1 sn backoff.
    pub async fn run(&self, cancel: CancellationToken) -> Result<(), GatewayError> {
        loop {
            tokio::select! {
                _ = cancel.cancelled() => return Ok(()),
                polled = self.sync_once() => match polled {
                    Ok(_) => {}
                    Err(error) => {
                        warn!(error = %error, "matrix sync hatası; 1 sn sonra yeniden");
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

/// Matrix `m.room.message` göndericisi.
#[derive(Debug, Clone)]
pub struct MatrixSender {
    http: reqwest::Client,
    homeserver: String,
    access_token: String,
}

impl MatrixSender {
    /// Yeni gönderici.
    #[must_use]
    pub fn new(
        http: reqwest::Client,
        homeserver_url: impl Into<String>,
        access_token: impl Into<String>,
    ) -> Self {
        Self {
            http,
            homeserver: homeserver_url.into().trim_end_matches('/').to_owned(),
            access_token: access_token.into(),
        }
    }

    /// Gövde sözleşmesi: `m.text` + opsiyonel rich-reply zarfı.
    #[must_use]
    pub fn build_body(message: &OutgoingMessage) -> Value {
        let mut body = json!({
            "msgtype": "m.text",
            "body": message.text,
        });
        if let Some(reply) = &message.reply_to {
            body["m.relates_to"] = json!({
                "m.in_reply_to": { "event_id": reply }
            });
        }
        body
    }
}

#[async_trait]
impl OutboundSender for MatrixSender {
    fn channel(&self) -> &str {
        "matrix"
    }

    async fn send(&self, message: OutgoingMessage) -> Result<DeliveryReceipt, GatewayError> {
        let txn = Uuid::now_v7();
        let url = format!(
            "{}/_matrix/client/v3/rooms/{}/send/m.room.message/{}",
            self.homeserver,
            encode_path_segment(&message.chat_id),
            encode_path_segment(&txn.to_string())
        );
        let response = self
            .http
            .put(&url)
            .bearer_auth(&self.access_token)
            .json(&Self::build_body(&message))
            .send()
            .await
            .map_err(|err| GatewayError::Network(err.to_string()))?;

        let status = response.status().as_u16();
        let body = response
            .text()
            .await
            .map_err(|err| GatewayError::Network(err.to_string()))?;
        if !(200..300).contains(&status) {
            return Err(GatewayError::Http {
                status,
                message: body.chars().take(300).collect(),
            });
        }
        let payload: Value = serde_json::from_str(&body)?;
        Ok(DeliveryReceipt {
            message_id: payload
                .get("event_id")
                .and_then(Value::as_str)
                .map(str::to_owned),
            sent_at_ms: now_unix_ms(),
        })
    }
}

/// Matrix adapter: `/sync` long-poll + `send/m.room.message` gönderici.
pub struct MatrixAdapter {
    source: Arc<PushInboundSource>,
    sync: MatrixSync,
    sender: Arc<ReliableOutboundSender>,
}

impl std::fmt::Debug for MatrixAdapter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MatrixAdapter")
            .field("channel", &"matrix")
            .finish()
    }
}

impl MatrixAdapter {
    /// Yapılandırmadan kurar.
    ///
    /// # Hatalar
    /// [`GatewayError::Config`] — token/own_user_id boş.
    pub fn new(config: MatrixConfig) -> Result<Self, GatewayError> {
        Self::with_parts(config, default_http_client())
    }

    /// HTTP istemcisi dışarıdan verilir (testler: wiremock).
    ///
    /// # Hatalar
    /// [`GatewayError::Config`] — token/own_user_id boş.
    pub fn with_parts(config: MatrixConfig, http: reqwest::Client) -> Result<Self, GatewayError> {
        if config.access_token.trim().is_empty() {
            return Err(GatewayError::Config("access_token boş".into()));
        }
        if config.own_user_id.trim().is_empty() {
            return Err(GatewayError::Config(
                "own_user_id boş (echo filtresi)".into(),
            ));
        }
        let source = Arc::new(PushInboundSource::new("matrix", 64));
        let sync = MatrixSync::new(http.clone(), config.clone(), source.sender());
        let default = default_bucket("matrix");
        let sender = Arc::new(ReliableOutboundSender::new(
            Arc::new(MatrixSender::new(
                http,
                &config.homeserver_url,
                &config.access_token,
            )),
            TokenBucket::new(
                config.capacity.unwrap_or(default.capacity() as u32),
                config.per_minute.unwrap_or(default.per_minute()),
            ),
            crate::delivery::RetryPolicy::default(),
        ));
        Ok(Self {
            source,
            sync,
            sender,
        })
    }
}

#[async_trait]
impl PlatformAdapter for MatrixAdapter {
    fn channel(&self) -> &str {
        "matrix"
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
        self.sync.run(cancel).await
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use serde_json::json;
    use wiremock::matchers::{bearer_token, method, query_param};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    fn config(base: String) -> MatrixConfig {
        MatrixConfig {
            homeserver_url: base,
            access_token: "syt-test".into(),
            own_user_id: "@bot:host".into(),
            sync_timeout_ms: 0,
            capacity: None,
            per_minute: None,
        }
    }

    fn sync_response() -> Value {
        json!({
            "next_batch": "s42_1",
            "rooms": { "join": {
                "!room:host": { "timeline": { "events": [
                    {
                        "type": "m.room.message",
                        "event_id": "$ev1",
                        "room_id": "!room:host",
                        "sender": "@ali:host",
                        "content": { "msgtype": "m.text", "body": "slotta mısın?" }
                    },
                    {
                        "type": "m.room.message",
                        "event_id": "$ev2",
                        "room_id": "!room:host",
                        "sender": "@bot:host",
                        "content": { "msgtype": "m.text", "body": "kendi mesajım (echo)" }
                    },
                    {
                        "type": "m.room.name",
                        "sender": "@ali:host",
                        "content": { "name": "Yeni ad" }
                    }
                ] } }
            } }
        })
    }

    #[tokio::test]
    async fn sync_loop_normalizes_foreign_messages_and_advances_since() {
        let server = MockServer::start().await;
        // SINCE'LI mock ÖNCE mount edilir: wiremock ilk eşleşen kaydı seçer;
        // since'siz ilk çağrı bu mock'ı atlar (eşleşmez), since'li ikinci
        // çağrı burada yakalanır (yanlışlıkla ilk mock'a düşmez).
        Mock::given(method("GET"))
            .and(query_param("since", "s42_1"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "next_batch": "s42_2", "rooms": { "join": {} }
            })))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(bearer_token("syt-test"))
            .and(query_param("timeout", "0"))
            .respond_with(ResponseTemplate::new(200).set_body_json(sync_response()))
            .expect(1)
            .mount(&server)
            .await;

        let (tx, mut rx) = tokio::sync::mpsc::channel(8);
        let sync = MatrixSync::new(default_http_client(), config(server.uri()), tx);

        // İlk tur: yalnız YABANCI m.room.message normalize edilir (echo ve
        // m.room.name atlanır).
        assert_eq!(sync.sync_once().await.unwrap(), 1);
        let incoming = rx.recv().await.unwrap();
        assert_eq!(incoming.channel, "matrix");
        assert_eq!(incoming.chat_id, "!room:host");
        assert_eq!(incoming.user_id, "@ali:host");
        assert_eq!(incoming.text, "slotta mısın?");
        assert_eq!(incoming.id.as_deref(), Some("$ev1"));

        // İkinci tur: since ilerledi, yeni mesaj yok.
        assert_eq!(sync.sync_once().await.unwrap(), 0);
        assert!(rx.try_recv().is_err());
    }

    #[tokio::test]
    async fn sync_loop_survives_http_errors_until_cancel() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(502))
            .mount(&server)
            .await;

        let (tx, _rx) = tokio::sync::mpsc::channel(8);
        let sync = MatrixSync::new(default_http_client(), config(server.uri()), tx);

        let cancel = CancellationToken::new();
        let task = {
            let cancel = cancel.clone();
            tokio::spawn(async move {
                let _ =
                    tokio::time::timeout(std::time::Duration::from_millis(1_500), sync.run(cancel))
                        .await;
            })
        };
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        cancel.cancel();
        task.await.unwrap();
    }

    #[tokio::test]
    async fn sender_puts_message_and_reads_event_id_receipt() {
        let server = MockServer::start().await;
        Mock::given(method("PUT"))
            .and(bearer_token("syt-test"))
            .and(wiremock::matchers::path_regex(
                r"/_matrix/client/v3/rooms/%21room%3Ahost/send/m\.room\.message/.*",
            ))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "event_id": "$sent1"
            })))
            .expect(1)
            .mount(&server)
            .await;

        let sender = MatrixSender::new(default_http_client(), server.uri(), "syt-test");
        let receipt = sender
            .send(OutgoingMessage::new("matrix", "!room:host", " geldim"))
            .await
            .unwrap();
        assert_eq!(receipt.message_id.as_deref(), Some("$sent1"));
    }

    #[tokio::test]
    async fn sender_reply_carries_in_reply_to_relation() {
        let reply = OutgoingMessage {
            reply_to: Some("$orig".into()),
            ..OutgoingMessage::new("matrix", "!r:h", "yanıt")
        };
        let body = MatrixSender::build_body(&reply);
        assert_eq!(
            body["m.relates_to"]["m.in_reply_to"]["event_id"],
            json!("$orig")
        );
        assert_eq!(body["msgtype"], json!("m.text"));
        let plain = MatrixSender::build_body(&OutgoingMessage::new("matrix", "!r:h", "düz"));
        assert!(plain.get("m.relates_to").is_none());
    }

    #[tokio::test]
    async fn path_segment_encoding() {
        assert_eq!(encode_path_segment("!room:host"), "%21room%3Ahost");
        assert_eq!(encode_path_segment("abc-._~"), "abc-._~");
    }

    #[tokio::test]
    async fn adapter_requires_token_and_own_user_id() {
        let mut cfg = config("https://hs".into());
        cfg.access_token = String::new();
        assert!(matches!(
            MatrixAdapter::new(cfg).unwrap_err(),
            GatewayError::Config(_)
        ));

        let mut cfg = config("https://hs".into());
        cfg.own_user_id = String::new();
        assert!(matches!(
            MatrixAdapter::new(cfg).unwrap_err(),
            GatewayError::Config(_)
        ));
    }
}
