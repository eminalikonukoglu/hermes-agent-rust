//! Discord Interactions HTTP ucu (feature `discord`): slash komutlarının
//! Ed25519 imzalı HTTP POST'larının doğrulanması (PLAN §11 discord satırı;
//! base-hermes `plugins/platforms/discord` SDK'sının interactions katmanı).
//!
//! # Discord Interactions sözleşmesi (Security → Interactions)
//!
//! Her HTTP isteği iki başlık taşır:
//!
//! * `X-Signature-Ed25519` — imzanın hex'i (64 bayt),
//! * `X-Signature-Timestamp` — isteğin unix zamanı (saniye, ondalık).
//!
//! İmza Ed25519 (RFC 8032) ile **`timestamp || body`** baytları üzerinden
//! uygulamanın public anahtarıyla doğrulanır. Doğrulama HİÇ bir gövde
//! ayrıştırmadan önce yapılır (PING dahi imzalıdır). Doğrulama hatası
//! → 401.
//!
//! İşleme:
//!
//! * `type: 1` (PING) → `{"type":1}` — URL doğrulama el sıkışması,
//! * `type: 2` (APPLICATION_COMMAND) → [`interaction_to_incoming`]
//!   normalizasyonuyla [`IncomingMessage`] üretilip inbound kaynağına
//!   yazılır; yanıt `{"type":5}` (DEFERRED_CHANNEL_MESSAGE_WITH_SOURCE) —
//!   gerçek yanıt bot token ile follow-up REST çağrısıdır (crate kapsamı
//!   dışı; gönderici katmanı mevcut `DiscordBotSender`),
//! * diğer tipler (component/autocomplete/modal) → v0 kapsam dışı; 200 ile
//!   `accepted:false` bildirilir.
//!
//! Tekrar koruması: interaction `id`'si sınırlı bir pencerede aklanır
//! ([`RecentInteractions`]); aynı id ikinci kez gelirse mesaj yeniden
//! yayınlanmaz ama istek aynı şekilde ACK'lenir (Discord retry'ı eminsiz
//! bitirsin). Timestamp tazeliği [`DiscordInteractions::with_max_skew`]
//! ile ayarlanır (varsayılan 5 dakika; pencere id aklamasının TTL'idir de).
//!
//! # Test altyapısı
//!
//! Doğrulama RFC 8032 §7.1 test vektörleriyle golden'a bağlıdır; uçtan uca
//! testler TEST 1 anahtar çiftiyle imza üretir — ağ gerekmez.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use ed25519_dalek::{Signature, Verifier, VerifyingKey};
use serde_json::{Value, json};
use tracing::warn;

use crate::adapter::PushInboundSource;
use crate::error::GatewayError;
use crate::inbound::{WebhookReceiver, WebhookRequest, WebhookResponse};
use crate::message::IncomingMessage;

/// Discord imza başlığı (hex Ed25519 imzası).
pub const SIGNATURE_HEADER: &str = "X-Signature-Ed25519";

/// Discord imza zaman başlığı (unix saniye).
pub const TIMESTAMP_HEADER: &str = "X-Signature-Timestamp";

/// Varsayılan timestamp tazelik penceresi: ±5 dakika (replay penceresini
/// makul kılar; Discord güvenlik yönlendirmesi).
pub const DEFAULT_MAX_SKEW: Duration = Duration::from_secs(300);

/// Interaction id tekrar aklamasının yaşama süresi — tazelik penceresiyle
/// aynıdır (aynı retry dalgası aynı pencerede gelir).
const DUPLICATE_TTL: Duration = DEFAULT_MAX_SKEW;

/// Aklanan interaction id sayısı tavanı (bellek üst sınırı; en eski düşer).
const DUPLICATE_CAPACITY: usize = 1024;

/// Interaction uçlarının webhook yolu.
const ROUTE: &str = "/hooks/discord/interactions";

/// Interaction doğrulama/işleme hataları.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum InteractionError {
    /// İmza başlığı yok/boş.
    #[error("imza başlığı eksik")]
    MissingSignature,
    /// Timestamp başlığı yok/boş.
    #[error("timestamp başlığı eksik")]
    MissingTimestamp,
    /// Public anahtar/imza/timestamp hex çözümlemesi başarısız.
    #[error("imza alanları çözümlenemedi")]
    Malformed,
    /// Ed25519 doğrulaması reddetti (RFC 8032).
    #[error("imza doğrulanamadı")]
    InvalidSignature,
    /// Timestamp tazelik penceresinin dışında.
    #[error("timestamp tazelik penceresinin dışında")]
    StaleTimestamp,
    /// Aynı interaction id pencere içinde zaten aklanmış.
    #[error("interaction tekrar geldi")]
    Duplicate,
}

/// Ed25519 doğrulamasının çekirdeği: `message` baytlarını `public_key_hex`
/// anahtarıyla `signature_hex` imzasına karşı denetler.
///
/// Hex büyük/küçük harf duyarsızdır; uzunluk (32/64 bayt) ve kodlama
/// hataları [`InteractionError::Malformed`] döner.
///
/// # Hatalar
/// [`InteractionError::Malformed`] / [`InteractionError::InvalidSignature`].
pub fn verify_ed25519(
    public_key_hex: &str,
    message: &[u8],
    signature_hex: &str,
) -> Result<(), InteractionError> {
    let key_bytes = decode_hex(public_key_hex).ok_or(InteractionError::Malformed)?;
    let key_array: [u8; 32] = key_bytes
        .try_into()
        .map_err(|_| InteractionError::Malformed)?;
    let verifying_key =
        VerifyingKey::from_bytes(&key_array).map_err(|_| InteractionError::Malformed)?;
    let signature_bytes = decode_hex(signature_hex).ok_or(InteractionError::Malformed)?;
    let signature_array: [u8; 64] = signature_bytes
        .try_into()
        .map_err(|_| InteractionError::Malformed)?;
    verifying_key
        .verify(message, &Signature::from_bytes(&signature_array))
        .map_err(|_| InteractionError::InvalidSignature)
}

/// Timestamp'in tazeliği: `|now - timestamp| <= max_skew`.
///
/// Geleceğe taşan timestamp'ler de reddedilir (simetri — replay penceresi
/// iki yönde de sıkı olmalı; saat kayması güvenlik açığına dönüşmez).
///
/// # Hatalar
/// [`InteractionError::Malformed`] / [`InteractionError::StaleTimestamp`].
pub fn timestamp_fresh(
    timestamp: &str,
    now: SystemTime,
    max_skew: Duration,
) -> Result<(), InteractionError> {
    let stamp_secs: u64 = timestamp
        .trim()
        .parse()
        .map_err(|_| InteractionError::Malformed)?;
    let stamp = UNIX_EPOCH + Duration::from_secs(stamp_secs);
    let delta = stamp
        .duration_since(now)
        .or_else(|_| now.duration_since(stamp))
        .unwrap_or_default();
    if delta > max_skew {
        return Err(InteractionError::StaleTimestamp);
    }
    Ok(())
}

/// Sınırlı interaction-id aklaması: aynı id `DUPLICATE_TTL` içinde ikinci
/// kez "yeni" görülmez. Kapasite dolunca en eski kayıt düşer — bellek üst
/// sınırı sabittir.
#[derive(Debug, Default)]
struct RecentInteractions {
    entries: VecDeque<(String, SystemTime)>,
}

impl RecentInteractions {
    /// Yeni kayıt mı? (`true` = ilk kez; kayıt her durumda aklanır.)
    fn observe(&mut self, id: &str, now: SystemTime) -> bool {
        // Süresi dolan kayıtlar budanır.
        self.entries
            .retain(|(_, seen)| now.duration_since(*seen).unwrap_or_default() <= DUPLICATE_TTL);
        let is_new = !self.entries.iter().any(|(seen, _)| seen == id);
        if is_new {
            self.entries.push_back((id.to_owned(), now));
            while self.entries.len() > DUPLICATE_CAPACITY {
                self.entries.pop_front();
            }
        }
        is_new
    }
}

/// Hex çözümleme (büyük/küçük harf duyarsız); bozuk dizide `None`.
fn decode_hex(input: &str) -> Option<Vec<u8>> {
    let input = input.trim();
    if input.len() % 2 != 0 {
        return None;
    }
    fn nibble(byte: u8) -> Option<u8> {
        match byte {
            b'0'..=b'9' => Some(byte - b'0'),
            b'a'..=b'f' => Some(byte - b'a' + 10),
            b'A'..=b'F' => Some(byte - b'A' + 10),
            _ => None,
        }
    }
    let mut decoded = Vec::with_capacity(input.len() / 2);
    for pair in input.as_bytes().chunks_exact(2) {
        decoded.push((nibble(pair[0])? << 4) | nibble(pair[1])?);
    }
    Some(decoded)
}

/// Discord Interactions webhook alıcısı ([`WebhookReceiver`]).
///
/// İmza doğrulaması → PING el sıkışması → APPLICATION_COMMAND
/// normalizasyonu hattını tek nesnede taşır. Public anahtar kuruluşta
/// çözümlenir (yapılandırma hatası erken yakalanır).
#[derive(Debug)]
pub struct DiscordInteractions {
    source: Arc<PushInboundSource>,
    verifying_key: VerifyingKey,
    max_skew: Duration,
    recent: Mutex<RecentInteractions>,
}

impl DiscordInteractions {
    /// Alıcıyı public anahtarla kurar.
    ///
    /// # Hatalar
    /// Anahtar hex'i çözülemez / 32 bayt değilse [`GatewayError::Config`].
    pub fn new(source: Arc<PushInboundSource>, public_key_hex: &str) -> Result<Self, GatewayError> {
        let key_bytes = decode_hex(public_key_hex)
            .ok_or_else(|| GatewayError::Config("public_key geçerli hex değil".into()))?;
        let key_array: [u8; 32] = key_bytes
            .try_into()
            .map_err(|_| GatewayError::Config("public_key 32 bayt olmalı".into()))?;
        let verifying_key = VerifyingKey::from_bytes(&key_array)
            .map_err(|_| GatewayError::Config("public_key ed25519 anahtarı değil".into()))?;
        Ok(Self {
            source,
            verifying_key,
            max_skew: DEFAULT_MAX_SKEW,
            recent: Mutex::new(RecentInteractions::default()),
        })
    }

    /// Tazelik penceresini değiştiren akıcı kurucu (testler).
    #[must_use]
    pub fn with_max_skew(mut self, max_skew: Duration) -> Self {
        self.max_skew = max_skew;
        self
    }

    /// İmza + tazelik denetimi: `timestamp || body` doğrulanır.
    ///
    /// # Hatalar
    /// [`InteractionError`] — çağıran 401'e çevirir.
    pub fn verify_request(
        &self,
        timestamp: &str,
        body: &[u8],
        signature_hex: &str,
    ) -> Result<(), InteractionError> {
        // Başlık varlığı: boşluk/eksik ayrımı 401'in nedeni olarak loglanır.
        if timestamp.trim().is_empty() {
            return Err(InteractionError::MissingTimestamp);
        }
        if signature_hex.trim().is_empty() {
            return Err(InteractionError::MissingSignature);
        }
        timestamp_fresh(timestamp, SystemTime::now(), self.max_skew)?;
        let mut message = Vec::with_capacity(timestamp.len() + body.len());
        message.extend_from_slice(timestamp.as_bytes());
        message.extend_from_slice(body);
        let signature_bytes = decode_hex(signature_hex).ok_or(InteractionError::Malformed)?;
        let signature_array: [u8; 64] = signature_bytes
            .try_into()
            .map_err(|_| InteractionError::Malformed)?;
        self.verifying_key
            .verify(&message, &Signature::from_bytes(&signature_array))
            .map_err(|_| InteractionError::InvalidSignature)
    }
}

/// Interaction gövdesini [`IncomingMessage`]'a çevirir (yalnız
/// APPLICATION_COMMAND). `chat_id` = `channel_id` (yoksa `guild_id`),
/// `user_id` = `member.user.id` (yoksa `user.id`), metin =
/// `/komut seçenek-değerleri…`. `id` alanına interaction id yazılır
/// (genel idempotency dedupe'uyla sinerji; bkz. `dedupe`).
///
/// # Hatalar
/// Zorunlu alanların (id/channel/user/data.name) eksikliği.
pub fn interaction_to_incoming(payload: &Value) -> Result<IncomingMessage, GatewayError> {
    let interaction_id = payload
        .get("id")
        .and_then(Value::as_str)
        .ok_or_else(|| GatewayError::Other("interaction id eksik".into()))?;
    let chat_id = payload
        .get("channel_id")
        .and_then(Value::as_str)
        .or_else(|| payload.get("guild_id").and_then(Value::as_str))
        .ok_or_else(|| GatewayError::Other("interaction channel_id eksik".into()))?
        .to_owned();
    let user_id = payload
        .pointer("/member/user/id")
        .and_then(Value::as_str)
        .or_else(|| payload.pointer("/user/id").and_then(Value::as_str))
        .ok_or_else(|| GatewayError::Other("interaction kullanıcı kimliği eksik".into()))?
        .to_owned();
    let command = payload
        .pointer("/data/name")
        .and_then(Value::as_str)
        .ok_or_else(|| GatewayError::Other("interaction komut adı eksik".into()))?;
    let mut text = format!("/{command}");
    if let Some(options) = payload.pointer("/data/options").and_then(Value::as_array) {
        for option in options {
            let value = match option.get("value") {
                Some(Value::String(value)) => value.clone(),
                Some(value) => value.to_string(),
                None => continue,
            };
            text.push(' ');
            text.push_str(&value);
        }
    }
    Ok(IncomingMessage::new("discord", chat_id, user_id, text)
        .with_id(interaction_id)
        .with_raw(payload.clone()))
}

/// 400 yanıtı (imza geçerli ama gövde bozuk — sunucu hatası değildir).
fn bad_request(detail: impl std::fmt::Display) -> WebhookResponse {
    WebhookResponse {
        status: 400,
        content_type: "application/json".into(),
        body: format!(r#"{{"error":"bad_request","detail":"{detail}"}}"#),
    }
}

#[async_trait]
impl WebhookReceiver for DiscordInteractions {
    fn route(&self) -> &str {
        ROUTE
    }

    async fn handle(&self, request: WebhookRequest) -> Result<WebhookResponse, GatewayError> {
        // 1) Başlıklar: eksikliği 401 (protokol ihlali modele sızmaz).
        let Some(timestamp) = request.header(TIMESTAMP_HEADER).map(str::to_owned) else {
            return Ok(WebhookResponse::unauthorized());
        };
        let Some(signature) = request.header(SIGNATURE_HEADER).map(str::to_owned) else {
            return Ok(WebhookResponse::unauthorized());
        };
        // 2) Doğrulama: gövdeye dokunmadan önce. Hata → 401 (neden ayrımı
        //    yalnız logda).
        if let Err(error) = self.verify_request(&timestamp, &request.body, &signature) {
            warn!(error = %error, "discord interactions doğrulaması reddedildi");
            return Ok(WebhookResponse::unauthorized());
        }
        // 3) Gövde JSON'u.
        let payload: Value = match serde_json::from_slice(&request.body) {
            Ok(value) => value,
            Err(error) => return Ok(bad_request(error)),
        };
        let interaction_type = payload.get("type").and_then(Value::as_i64).unwrap_or(0);
        match interaction_type {
            1 => Ok(WebhookResponse::ok(json!({ "type": 1 }).to_string())),
            2 => {
                // Tekrar koruması: aynı id pencere içinde yeniden yayınlanmaz
                // ama yine ACK'lenir (Discord retry'ı eminsiz bitirsin).
                let interaction_id = payload.get("id").and_then(Value::as_str).unwrap_or("");
                let duplicate = !self
                    .recent
                    .lock()
                    .map(|mut recent| recent.observe(interaction_id, SystemTime::now()))
                    .unwrap_or_else(|_| {
                        tracing::error!("interactions aklama kilidi zehirlendi");
                        // Kilit bozuksa güvenli taraf: yeniden yayınlatma.
                        false
                    });
                if duplicate {
                    return Ok(WebhookResponse::ok(json!({ "type": 5 }).to_string()));
                }
                let message = match interaction_to_incoming(&payload) {
                    Ok(message) => message,
                    Err(error) => return Ok(WebhookResponse::server_error(error)),
                };
                match self.source.sender().send(message).await {
                    Ok(()) => Ok(WebhookResponse::ok(json!({ "type": 5 }).to_string())),
                    Err(_) => Ok(WebhookResponse::service_unavailable(
                        "inbound kuyruğu kapalı",
                    )),
                }
            }
            _ => Ok(WebhookResponse::ok(
                json!({ "accepted": false, "reason": "unsupported interaction type" }).to_string(),
            )),
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use crate::adapter::InboundSource;
    use ed25519_dalek::{Signer, SigningKey};
    use serde_json::json;

    /// RFC 8032 §7.1 TEST 1 anahtar çifti (golden vektör kaynaklı).
    const TEST1_SEED_HEX: &str = "9d61b19deffd5a60ba844af492ec2cc44449c5697b326919703bac031cae7f60";
    const TEST1_PUB_HEX: &str = "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a";
    const TEST1_SIG_HEX: &str = "e5564300c360ac729086e2cc806e828a84877f1eb8e5d974d873e065224901555fb8821590a33bacc61e39701cf9b46bd25bf5f0595bbe24655141438e7a100b";

    /// RFC 8032 §7.1 TEST 3: 2 baytlık `af82` mesajı.
    const TEST3_PUB_HEX: &str = "fc51cd8e6218a1a38da47ed00230f0580816ed13ba3303ac5deb911548908025";
    const TEST3_MSG_HEX: &str = "af82";
    const TEST3_SIG_HEX: &str = "6291d657deec24024827e69c3abe01a30ce548a284743a445e3680d7db5ac3ac18ff9b538d16f290ae67f760984dc6594a7c15e9716ed28dc027beceea1ec40a";

    /// RFC 8032 §7.1 golden vektörleri: boş mesaj, 2 baytlık mesaj ve
    /// bozuk/kısa imza reddi.
    #[test]
    fn rfc8032_test_vectors_verify() {
        // TEST 1: boş mesaj.
        assert_eq!(verify_ed25519(TEST1_PUB_HEX, b"", TEST1_SIG_HEX), Ok(()));
        // TEST 3: af82.
        let message = decode_hex(TEST3_MSG_HEX).unwrap();
        assert_eq!(
            verify_ed25519(TEST3_PUB_HEX, &message, TEST3_SIG_HEX),
            Ok(())
        );
        // Bozuk imza: son bayt değişir.
        let mut tampered = TEST1_SIG_HEX.to_owned();
        let last = tampered.pop().unwrap_or_default();
        tampered.push(if last == 'a' { 'b' } else { 'a' });
        assert_eq!(
            verify_ed25519(TEST1_PUB_HEX, b"", &tampered),
            Err(InteractionError::InvalidSignature)
        );
        // Kısa imza/bozuk anahtar: Malformed.
        assert_eq!(
            verify_ed25519(TEST1_PUB_HEX, b"", "abcd"),
            Err(InteractionError::Malformed)
        );
        assert_eq!(
            verify_ed25519("zz", b"", TEST1_SIG_HEX),
            Err(InteractionError::Malformed)
        );
    }

    /// Timestamp tazeliği: pencere içinde kabul, her iki yönde taşma red,
    /// bozuk sayı Malformed (sabit referans anıyla deterministik).
    #[test]
    fn timestamp_freshness_bounds() {
        let now = UNIX_EPOCH + Duration::from_secs(1_800_000_000);
        let window = Duration::from_secs(300);
        assert_eq!(timestamp_fresh("1800000000", now, window), Ok(()));
        assert_eq!(timestamp_fresh("1800000300", now, window), Ok(()));
        assert_eq!(
            timestamp_fresh("1799999699", now, window),
            Err(InteractionError::StaleTimestamp)
        );
        assert_eq!(
            timestamp_fresh("1800000301", now, window),
            Err(InteractionError::StaleTimestamp)
        );
        assert_eq!(
            timestamp_fresh("on-iki", now, window),
            Err(InteractionError::Malformed)
        );
    }

    /// Aynı id pencere içinde tek kez "yeni"dir; kapasite dolunca en eski
    /// kayıt düşer; TTL dolunca id unutulur.
    #[test]
    fn recent_interactions_dedupe_is_bounded() {
        let base = UNIX_EPOCH;
        let mut recent = RecentInteractions::default();
        assert!(recent.observe("a", base));
        assert!(!recent.observe("a", base), "aynı an içinde tekrar değil");
        assert!(recent.observe("b", base));

        // Kapasite taşması: en eski kayıt düşer.
        for index in 0..DUPLICATE_CAPACITY {
            let id = format!("flood-{index}");
            assert!(recent.observe(&id, base));
        }
        assert!(
            !recent.entries.iter().any(|(id, _)| id == "a"),
            "en eski kayıt düşmüş olmalı"
        );
        // TTL dolunca id unutulur ve yeniden kabul edilir.
        let later = base + DUPLICATE_TTL + Duration::from_secs(1);
        assert!(recent.observe("a", later));
    }

    /// TEST 1 tohumundan imzalayıcı kurar (uçtan uca testlerin üretici
    /// tarafı; doğrulayıcı ayrıca golden vektörle sabitlenir).
    fn signing_key() -> SigningKey {
        let seed: [u8; 32] = decode_hex(TEST1_SEED_HEX).unwrap().try_into().unwrap();
        SigningKey::from_bytes(&seed)
    }

    /// Ham gövdeyi TEST 1 anahtarıyla imzalayan istek kurucusu.
    fn signed_body(body: &[u8], timestamp: &str) -> WebhookRequest {
        let mut message = timestamp.as_bytes().to_vec();
        message.extend_from_slice(body);
        let signature = signing_key().sign(&message);
        WebhookRequest {
            method: "POST".into(),
            path: "/hooks/discord/interactions".into(),
            headers: vec![
                (
                    "X-Signature-Ed25519".into(),
                    crate::sender::hmac::to_hex(&signature.to_bytes()),
                ),
                ("X-Signature-Timestamp".into(), timestamp.into()),
            ],
            body: body.to_vec(),
            query: None,
        }
    }

    /// Şimdiki unix saniyesi (tazelik penceresi gerçek saate göre işlediği
    /// için mutlu-yol testleri güncel damga kullanır; pencere ±300 sn).
    fn unix_now() -> String {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs()
            .to_string()
    }

    /// Payload'ı TEST 1 anahtarıyla imzalayan istek kurucusu.
    fn signed_request(payload: &Value, timestamp: &str) -> WebhookRequest {
        signed_body(payload.to_string().as_bytes(), timestamp)
    }

    fn interactions() -> DiscordInteractions {
        let source = Arc::new(PushInboundSource::new("discord", 8));
        DiscordInteractions::new(source, TEST1_PUB_HEX).unwrap()
    }

    /// PING el sıkışması: imzalı type:1 → 200 `{"type":1}`.
    #[tokio::test]
    async fn ping_handshake_accepts_signed_ping() {
        let interactions = interactions();
        let request = signed_request(&json!({ "type": 1 }), &unix_now());
        let response = interactions.handle(request).await.unwrap();
        assert_eq!(response.status, 200);
        assert_eq!(response.body, r#"{"type":1}"#);
    }

    /// APPLICATION_COMMAND: normalize edilip kaynağa yazılır, `{"type":5}`
    /// ACK döner; metin `/komut değerler…` biçimindedir.
    #[tokio::test]
    async fn application_command_pushes_normalized_message() {
        let source = Arc::new(PushInboundSource::new("discord", 8));
        let interactions = DiscordInteractions::new(Arc::clone(&source), TEST1_PUB_HEX).unwrap();
        let payload = json!({
            "id": "990001",
            "type": 2,
            "channel_id": "CH-1",
            "member": { "user": { "id": "U-7", "username": "ada" } },
            "data": {
                "id": "cmd-1",
                "name": "ask",
                "options": [
                    { "name": "question", "type": 3, "value": "Rust nedir?" },
                    { "name": "depth", "type": 4, "value": 2 }
                ]
            }
        });
        let ts = unix_now();
        let request = signed_request(&payload, &ts);
        let response = interactions.handle(request).await.unwrap();
        assert_eq!(response.status, 200);
        assert_eq!(response.body, r#"{"type":5}"#);

        let incoming = source.subscribe().unwrap().recv().await.unwrap();
        assert_eq!(incoming.channel, "discord");
        assert_eq!(incoming.chat_id, "CH-1");
        assert_eq!(incoming.user_id, "U-7");
        assert_eq!(incoming.text, "/ask Rust nedir? 2");
        assert_eq!(incoming.id.as_deref(), Some("990001"));
    }

    /// Aynı interaction id ikinci kez gelirse yayınlanmaz ama ACK aynı
    /// kalır (retry eminsizliği).
    #[tokio::test]
    async fn duplicate_interaction_is_acked_without_republish() {
        let source = Arc::new(PushInboundSource::new("discord", 8));
        let interactions = DiscordInteractions::new(Arc::clone(&source), TEST1_PUB_HEX).unwrap();
        let payload = json!({
            "id": "990002",
            "type": 2,
            "channel_id": "CH-1",
            "user": { "id": "U-7" },
            "data": { "id": "cmd-1", "name": "ping", "options": [] }
        });
        let ts = unix_now();
        let request = signed_request(&payload, &ts);
        let response = interactions.handle(request).await.unwrap();
        assert_eq!(response.body, r#"{"type":5}"#);
        let request = signed_request(&payload, &ts);
        let response = interactions.handle(request).await.unwrap();
        assert_eq!(response.body, r#"{"type":5}"#, "ACK aynı");

        // Yalnız bir mesaj yayınlanmış olmalı.
        let mut receiver = source.subscribe().unwrap();
        assert!(receiver.try_recv().is_ok());
        assert!(receiver.try_recv().is_err());
    }

    /// İmza bozuksa (kancalanmış gövde) 401; gövde ayrıştırılmaz bile.
    #[tokio::test]
    async fn tampered_body_is_unauthorized() {
        let interactions = interactions();
        let mut request = signed_request(&json!({ "type": 1 }), &unix_now());
        // İmza orijinal gövdeye ait; gövdeyi değiştir → 401.
        request.body = br#"{"type": 2}"#.to_vec();
        let response = interactions.handle(request).await.unwrap();
        assert_eq!(response.status, 401);
    }

    /// Taze olmayan timestamp 401 döner: epoch ("0") her gerçek anda
    /// pencerenin dışındadır — test zamandan bağımsızdır.
    #[tokio::test]
    async fn stale_timestamp_is_unauthorized() {
        let interactions = interactions();
        let request = signed_request(&json!({ "type": 1 }), "0");
        let response = interactions.handle(request).await.unwrap();
        assert_eq!(response.status, 401);
    }

    /// Başlık eksikliği 401; desteklenmeyen tip 200 `accepted:false`;
    /// imza geçerli ama gövde JSON değilse 400.
    #[tokio::test]
    async fn missing_headers_unsupported_type_and_bad_body() {
        let interactions = interactions();
        let ts = unix_now();
        let mut request = signed_request(&json!({ "type": 1 }), &ts);
        request.headers.clear();
        let response = interactions.handle(request).await.unwrap();
        assert_eq!(response.status, 401);

        let request = signed_request(&json!({ "type": 3, "data": {} }), &ts);
        let response = interactions.handle(request).await.unwrap();
        assert_eq!(response.status, 200);
        assert!(response.body.contains("accepted"));

        // İmza geçerli (aynı bozuk gövde imzalandı) ama gövde JSON değil → 400.
        let request = signed_body(b"bozuk-json", &ts);
        let response = interactions.handle(request).await.unwrap();
        assert_eq!(response.status, 400);
    }
}
