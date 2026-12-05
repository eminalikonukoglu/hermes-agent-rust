//! Ham CDP istemcisi: hedef keşfi (HTTP `/json`) + WebSocket JSON-RPC 2.0
//! çerçeveleme (docs/10-adapters.md §4.3 "ham CDP" PoC kararı; chromiumoxide
//! yerine tungstenite — crate-local bağımlılık, minimal protokol yüzeyi).
//!
//! ## JSON-RPC çerçeveleme
//!
//! - İstek: `{"id": N, "method": "<domain>.<method>", "params": {...}}`
//! - Yanıt: `{"id": N, "result": {...}}` veya `{"id": N, "error": {...}}`
//! - Olaylar `id`siz gelir ve tek-komut akışında atılır (navigate'in
//!   `Page.loadEventFired` beklentisi özel olarak ele alınır).
//!
//! Bağlantı yaşam döngüsü: her tool çağrısı kendi keşif + bağlantı + kapanış
//! döngüsünü kurar (stateless). Kalıcı CDP supervisor/frame pump docs/10 §4.3
//! kapsamında Phase 2/3'te `hermes-browser-api` katmanına aittir.

use std::sync::Arc;
use std::time::{Duration, Instant};

use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async};
use tokio_util::sync::CancellationToken;

use crate::error::BrowserError;

/// Tek okuma için üst zaman aşımı (deadline verilmediyse).
pub const MESSAGE_TIMEOUT: Duration = Duration::from_secs(10);

/// `Page.navigate` sonrası `Page.loadEventFired` bekleme süresi.
pub const NAVIGATE_SETTLE_TIMEOUT: Duration = Duration::from_secs(5);

/// `/json` keşif yanıtındaki tek hedef kaydı.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CdpTarget {
    /// Hedef kimliği (`Target.closeTarget` vb. için).
    pub id: String,
    /// Hedef türü (`page`, `iframe`, `service_worker`…).
    pub kind: String,
    /// Hedefin şu anki URL'si.
    pub url: String,
    /// Hedefin başlığı.
    pub title: String,
    /// WebSocket uç noktası (`ws://127.0.0.1:<port>/devtools/page/<id>`).
    pub ws_url: String,
}

/// `/json` yanıtını hedef listesine ayrıştırır; `type:"page"` ve geçerli
/// WebSocket adresi taşıyan hedefler öne alınır. Saf fonksiyon.
#[must_use]
pub fn parse_targets(body: &str) -> Vec<CdpTarget> {
    let Ok(values) = serde_json::from_str::<Vec<Value>>(body) else {
        return Vec::new();
    };
    let mut pages = Vec::new();
    let mut others = Vec::new();
    for value in values {
        let Some(id) = value.get("id").and_then(Value::as_str) else {
            continue;
        };
        let kind = value
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let ws_url = value
            .get("webSocketDebuggerUrl")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let ws_ready = !ws_url.is_empty();
        let target = CdpTarget {
            id: id.to_owned(),
            kind: kind.clone(),
            url: value
                .get("url")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            title: value
                .get("title")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            ws_url,
        };
        if kind == "page" && ws_ready {
            pages.push(target);
        } else {
            others.push(target);
        }
    }
    pages.extend(others);
    pages
}

/// Keşif + bağlantı yapılandırması.
#[derive(Debug, Clone)]
pub struct CdpConfig {
    /// CDP HTTP host (varsayılan loopback).
    pub host: String,
    /// CDP HTTP/WebSocket portu.
    pub port: u16,
    /// İşlem başına üst zaman aşımı.
    pub timeout: Duration,
}

impl CdpConfig {
    /// Loopback varsayılanlarıyla yapılandırma.
    #[must_use]
    pub fn new(port: u16) -> Self {
        Self {
            host: "127.0.0.1".into(),
            port,
            timeout: Duration::from_secs(15),
        }
    }

    /// `/json` keşif URL'si.
    #[must_use]
    pub fn discovery_url(&self) -> String {
        format!("http://{}:{}/json", self.host, self.port)
    }
}

/// Hedefleri keşfeder: HTTP GET `<config>/json` → [`parse_targets`] → ilk
/// sayfa hedefi.
///
/// # Errors
/// Ağ/HTTP arızası [`BrowserError::Discovery`]; sayfa hedefi yoksa
/// [`BrowserError::NoPageTarget`].
pub async fn discover_page_target(
    config: &CdpConfig,
    http: Arc<reqwest::Client>,
) -> Result<CdpTarget, BrowserError> {
    let response = http
        .get(config.discovery_url())
        .timeout(config.timeout)
        .send()
        .await
        .map_err(|err| BrowserError::Discovery(err.to_string()))?
        .error_for_status()
        .map_err(|err| BrowserError::Discovery(err.to_string()))?;
    let body = response
        .text()
        .await
        .map_err(|err| BrowserError::Discovery(err.to_string()))?;
    let targets = parse_targets(&body);
    targets
        .into_iter()
        .find(|t| t.kind == "page" && !t.ws_url.is_empty())
        .ok_or(BrowserError::NoPageTarget)
}

/// Komut deadline'ı ile sabit olay bekleme süresinin kesişimi.
#[must_use]
pub fn settle_deadline(deadline: Option<Instant>) -> Instant {
    let fixed = Instant::now() + NAVIGATE_SETTLE_TIMEOUT;
    match deadline {
        Some(deadline) => deadline.min(fixed),
        None => fixed,
    }
}

/// CDP WebSocket bağlantısı: sıralı istek/yanıt oturumu.
pub struct CdpConnection {
    ws: WebSocketStream<MaybeTlsStream<TcpStream>>,
    next_id: u64,
    cancel: CancellationToken,
}

impl CdpConnection {
    /// Hedefin WebSocket adresine bağlanır.
    ///
    /// # Errors
    /// Bağlantı/red-detayları [`BrowserError::Connect`].
    pub async fn connect(ws_url: &str, cancel: CancellationToken) -> Result<Self, BrowserError> {
        let (ws, _response) = connect_async(ws_url)
            .await
            .map_err(|err| BrowserError::Connect(err.to_string()))?;
        Ok(Self {
            ws,
            next_id: 1,
            cancel,
        })
    }

    /// Tek komut gönderir ve eşleşen yanıtı bekler; aradaki olaylar atılır.
    ///
    /// # Errors
    /// Yazma/okuma arızası, JSON-RPC `error` nesnesi, zaman aşımı veya
    /// iptal sinyali.
    pub async fn send_command(
        &mut self,
        method: &str,
        params: Value,
        deadline: Option<Instant>,
    ) -> Result<Value, BrowserError> {
        let id = self.next_id;
        self.next_id += 1;
        self.send_raw(id, method, params, deadline).await?;
        loop {
            let Some(text) = self.read_text(deadline).await? else {
                continue; // ping/pong çerçevesi: sonraki mesaja geç
            };
            let value: Value = serde_json::from_str(&text)
                .map_err(|err| BrowserError::Protocol(err.to_string()))?;
            if value.get("id").and_then(Value::as_u64) != Some(id) {
                continue; // olay ya da yabancı yanıt
            }
            return decode_result(value);
        }
    }

    /// Komut gönderir, yanıtını bekler ve **sonrasında** verilen olayın
    /// gelmesini bekler (navigate için `Page.loadEventFired`).
    ///
    /// Olay zaman aşımına düşerse komut yanıtı yine döner (`loaded: false`
    /// bilgisiyle) — zayıf sinyal gezinmeyi hata yapmaz (best-effort).
    ///
    /// # Errors
    /// [`send_command`] hataları.
    pub async fn send_command_awaiting_event(
        &mut self,
        method: &str,
        params: Value,
        event_method: &str,
        deadline: Option<Instant>,
    ) -> Result<(Value, bool), BrowserError> {
        let id = self.next_id;
        self.next_id += 1;
        self.send_raw(id, method, params, deadline).await?;

        let settle_until = settle_deadline(deadline);
        let mut response: Option<Value> = None;
        let mut loaded = false;
        loop {
            if Instant::now() >= settle_until {
                break;
            }
            let remaining = settle_until.duration_since(Instant::now());
            let Some(text) = self.read_text_within(remaining).await? else {
                continue;
            };
            let value: Value = serde_json::from_str(&text)
                .map_err(|err| BrowserError::Protocol(err.to_string()))?;
            if value.get("id").and_then(Value::as_u64) == Some(id) {
                response = Some(decode_result(value)?);
                if loaded {
                    break;
                }
            } else if value.get("method").and_then(Value::as_str) == Some(event_method) {
                loaded = true;
                if response.is_some() {
                    break;
                }
            }
        }
        let response = response.ok_or_else(|| BrowserError::Timeout("komut yanıtı yok".into()))?;
        Ok((response, loaded))
    }

    /// Bağlantıyı kapatır (idempotent: düşürme de yeterlidir).
    pub async fn shutdown(&mut self) {
        let _ = self.ws.close(None).await;
    }

    /// Ham istek gönderir.
    async fn send_raw(
        &mut self,
        id: u64,
        method: &str,
        params: Value,
        deadline: Option<Instant>,
    ) -> Result<(), BrowserError> {
        let request = json!({ "id": id, "method": method, "params": params });
        let text = serde_json::to_string(&request)
            .map_err(|err| BrowserError::Protocol(err.to_string()))?;
        let cancel = self.cancel.clone();
        let send = async {
            self.ws
                .send(Message::text(text))
                .await
                .map_err(|err| BrowserError::Connect(err.to_string()))
        };
        with_deadline(send, deadline, &cancel, "komut gönderimi").await
    }

    /// Sonraki metin çerçevesini okur; ping/pong `None` döner (atlanır).
    async fn read_text(
        &mut self,
        deadline: Option<Instant>,
    ) -> Result<Option<String>, BrowserError> {
        let cancel = self.cancel.clone();
        let read = async { self.next_frame().await };
        let message = with_deadline(read, deadline, &cancel, "yanıt okuma").await?;
        Ok(classify_frame(message))
    }

    /// Kalan süre sınırlı okuma ([`read_text`] zaman aşımılı hâli).
    async fn read_text_within(
        &mut self,
        remaining: Duration,
    ) -> Result<Option<String>, BrowserError> {
        let cancel = self.cancel.clone();
        let read = async { self.next_frame().await };
        let message = tokio::select! {
            () = cancel.cancelled() => return Err(BrowserError::Closed),
            result = tokio::time::timeout(remaining, read) => match result {
                Ok(inner) => inner?,
                Err(_elapsed) => return Err(BrowserError::Timeout("yanıt okuma".into())),
            },
        };
        Ok(classify_frame(message))
    }

    /// WebSocket'ten sonraki çerçeveyi okur; akış biterse `Closed`.
    async fn next_frame(&mut self) -> Result<Message, BrowserError> {
        self.ws
            .next()
            .await
            .ok_or(BrowserError::Closed)?
            .map_err(|err| BrowserError::Connect(err.to_string()))
    }
}

/// Çerçeve sınıflandırması: metin → `Some`, ping/pong → `None` (atla),
/// close → hata, diğer → protokol hatası.
fn classify_frame(message: Message) -> Option<String> {
    match message {
        Message::Text(text) => Some(text.as_str().to_owned()),
        Message::Ping(_) | Message::Pong(_) => None,
        Message::Close(_) => None, // kapama bildirimi: sonraki okuma Closed üretir
        other => {
            tracing::debug!(frame = ?other, "metin olmayan çerçeve atlandı");
            None
        }
    }
}

/// JSON-RPC yanıt gövdesini `result`/`error` ikiliğine çözer.
fn decode_result(value: Value) -> Result<Value, BrowserError> {
    if let Some(error) = value.get("error") {
        return Err(BrowserError::Rpc {
            message: error
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("bilinmeyen CDP hatası")
                .to_owned(),
        });
    }
    Ok(value.get("result").cloned().unwrap_or(Value::Null))
}

/// İptal + deadline bilinçli genel sarmalayıcı.
async fn with_deadline<F, T>(
    future: F,
    deadline: Option<Instant>,
    cancel: &CancellationToken,
    what: &'static str,
) -> Result<T, BrowserError>
where
    F: std::future::Future<Output = Result<T, BrowserError>>,
{
    let timeout_fut = match deadline {
        Some(deadline) => tokio::time::timeout_at(tokio::time::Instant::from_std(deadline), future),
        None => tokio::time::timeout(MESSAGE_TIMEOUT, future),
    };
    tokio::select! {
        () = cancel.cancelled() => Err(BrowserError::Closed),
        result = timeout_fut => match result {
            Ok(inner) => inner,
            Err(_elapsed) => Err(BrowserError::Timeout(what.to_owned())),
        },
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    #[test]
    fn parse_targets_prefers_pages_and_skips_empty_ws_urls() {
        let body = r#"[
            {"id": "ws-1", "type": "service_worker", "url": "sw://x", "title": "", "webSocketDebuggerUrl": "ws://h/sw"},
            {"id": "p1", "type": "page", "url": "https://a", "title": "A", "webSocketDebuggerUrl": "ws://h/devtools/page/p1"},
            {"id": "p2", "type": "page", "url": "about:blank", "title": "B", "webSocketDebuggerUrl": ""}
        ]"#;
        let targets = parse_targets(body);
        assert_eq!(targets[0].id, "p1");
        assert_eq!(targets[0].kind, "page");
        assert_eq!(targets[0].ws_url, "ws://h/devtools/page/p1");
        assert_eq!(targets[1].id, "ws-1");
        // p2: ws_url boş → kullanılabilir sayfa değil, sona düşer; keşif
        // (`discover_page_target`) onu asla seçmez (kind==page && ws_url dolu).
        assert_eq!(targets.last().unwrap().id, "p2");
    }

    #[test]
    fn parse_targets_handles_broken_body() {
        assert!(parse_targets("not json").is_empty());
        assert!(parse_targets("[]").is_empty());
    }

    #[test]
    fn config_builds_loopback_urls() {
        let config = CdpConfig::new(9222);
        assert_eq!(config.host, "127.0.0.1");
        assert_eq!(config.discovery_url(), "http://127.0.0.1:9222/json");
    }

    #[test]
    fn decode_result_maps_error_object() {
        let err = decode_result(serde_json::json!({"id": 1, "error": {"message": "Bozuk istek"}}))
            .unwrap_err();
        assert!(err.to_string().contains("Bozuk istek"));
        let ok = decode_result(serde_json::json!({"id": 1, "result": {"v": 7}})).unwrap();
        assert_eq!(ok["v"], 7);
    }
}
