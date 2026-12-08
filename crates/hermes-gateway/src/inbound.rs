//! Inbound webhook yüzeyi: HTTP-çerçevesiz, test edilebilir dispatch.
//!
//! Görev kararı: axum **crate-local eklenmez**; HTTP sunucu katmanı (axum
//! router → [`WebhookRequest`] kurulumu → [`WebhookDispatcher::dispatch`])
//! `hermes-api` agent'ının alanıdır. Burada çerçeve-bağımsız sözleşmeler
//! tanımlanır:
//! * [`WebhookReceiver`] — yolu olan alıcı (ör. `/hooks/telegram`),
//! * [`HandlerFn`] — fonksiyon-tabanlı alıcı (testler/kuşak),
//! * [`WebhookDispatcher`] — yol önekine göre dağıtım; hata → 500 yanıtı.
//!
//! Platform alıcıları ([`TelegramWebhook`], [`GenericWebhook`]) payload'ı
//! [`crate::payload`] parser'larıyla [`IncomingMessage`]'a çevirip
//! [`PushInboundSource::sender`] kanalına yazar.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use async_trait::async_trait;

use crate::adapter::PushInboundSource;
use crate::error::GatewayError;
use crate::sender::hmac;
use crate::sender::webhook::SIGNATURE_HEADER;

/// Ham HTTP isteğinin çerçeve-bağımsız kopyası.
#[derive(Debug, Clone)]
pub struct WebhookRequest {
    /// HTTP metodu (`POST`…).
    pub method: String,
    /// İstek yolu (sorgu hariç, örn. `/hooks/telegram`).
    pub path: String,
    /// Başlık çiftleri (ad, değer); büyük/küçük harf korunur.
    pub headers: Vec<(String, String)>,
    /// Gövde baytları.
    pub body: Vec<u8>,
    /// Sorgu dizesi (`?` sonrası ham metin; Meta/WhatsApp hub doğrulaması
    /// gibi GET-tabanlı anlaşmalar için). HTTP katmanı vermezse `None`.
    pub query: Option<String>,
}

impl WebhookRequest {
    /// Başlık okuma — büyük/küçük harf duyarsız (HTTP/2 normalize uyumlu).
    #[must_use]
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }

    /// Sorgu parametresi okuma (`application/x-www-form-urlencoded`
    /// çözümlemesi: `+` → boşluk, `%XX` çözümü; eksik sorguda `None`).
    #[must_use]
    pub fn query_param(&self, name: &str) -> Option<String> {
        let query = self.query.as_deref()?;
        for pair in query.split('&') {
            let (key, value) = match pair.split_once('=') {
                Some((key, value)) => (key, value),
                None => (pair, ""),
            };
            if url_decode(key) == name {
                return Some(url_decode(value));
            }
        }
        None
    }
}

/// Küçük URL-decoder: `%XX` ve `+` → boşluk; bozuk `%` dizileri ham kalır.
fn url_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        match bytes[index] {
            b'+' => {
                decoded.push(b' ');
                index += 1;
            }
            b'%' if index + 2 < bytes.len() => {
                let high = (bytes[index + 1] as char).to_digit(16);
                let low = (bytes[index + 2] as char).to_digit(16);
                if let (Some(high), Some(low)) = (high, low) {
                    decoded.push((high * 16 + low) as u8);
                    index += 3;
                } else {
                    decoded.push(bytes[index]);
                    index += 1;
                }
            }
            byte => {
                decoded.push(byte);
                index += 1;
            }
        }
    }
    String::from_utf8_lossy(&decoded).into_owned()
}

/// HTTP yanıtı.
#[derive(Debug, Clone, PartialEq)]
pub struct WebhookResponse {
    /// HTTP durum kodu.
    pub status: u16,
    /// `Content-Type` (varsayılan `application/json`).
    pub content_type: String,
    /// Yanıt gövdesi.
    pub body: String,
}

impl WebhookResponse {
    /// 200 JSON yanıtı.
    #[must_use]
    pub fn ok(body: impl Into<String>) -> Self {
        Self {
            status: 200,
            content_type: "application/json".into(),
            body: body.into(),
        }
    }

    /// 200 düz metin yanıtı (Slack echo vb.).
    #[must_use]
    pub fn text(body: impl Into<String>) -> Self {
        Self {
            status: 200,
            content_type: "text/plain; charset=utf-8".into(),
            body: body.into(),
        }
    }

    /// 404 yanıtı.
    #[must_use]
    pub fn not_found() -> Self {
        Self {
            status: 404,
            content_type: "application/json".into(),
            body: r#"{"error":"not_found"}"#.into(),
        }
    }

    /// 401 yanıtı (imza/secret uyuşmazlığı).
    #[must_use]
    pub fn unauthorized() -> Self {
        Self {
            status: 401,
            content_type: "application/json".into(),
            body: r#"{"error":"unauthorized"}"#.into(),
        }
    }

    /// 500 yanıtı.
    #[must_use]
    pub fn server_error(detail: impl std::fmt::Display) -> Self {
        Self {
            status: 500,
            content_type: "application/json".into(),
            body: format!(r#"{{"error":"internal","detail":"{detail}"}}"#),
        }
    }

    /// 503 yanıtı (downstream kuyruk kapalı vb.).
    #[must_use]
    pub fn service_unavailable(detail: impl std::fmt::Display) -> Self {
        Self {
            status: 503,
            content_type: "application/json".into(),
            body: format!(r#"{{"error":"unavailable","detail":"{detail}"}}"#),
        }
    }
}

/// Alıcı sözleşmesi: yol önekine sahip ham webhook işleyicisi.
///
/// Protokol hataları `Err` yerine HTTP yanıtına çevrilir (4xx/5xx) —
/// çağıran HTTP katmanının yalnız beklenmedik iç hatalar (panic-grade)
/// `Err` görmesi gerekir.
#[async_trait]
pub trait WebhookReceiver: Send + Sync {
    /// Bu alıcının yolu (ör. `/hooks/telegram`).
    fn route(&self) -> &str;

    /// İsteği işler.
    ///
    /// # Hatalar
    /// Beklenmedik iç hata; dispatcher bunu 500'e çevirir.
    async fn handle(&self, request: WebhookRequest) -> Result<WebhookResponse, GatewayError>;
}

/// Fonksiyon-tabanlı alıcı imzası (boxed future — dyn-compatible).
pub type HandlerFn = Arc<
    dyn Fn(
            WebhookRequest,
        ) -> Pin<Box<dyn Future<Output = Result<WebhookResponse, GatewayError>> + Send>>
        + Send
        + Sync,
>;

/// Kapanışı [`HandlerFn`]'e çeviren yardımcı.
pub fn handler_fn<F, Fut>(handler: F) -> HandlerFn
where
    F: Fn(WebhookRequest) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = Result<WebhookResponse, GatewayError>> + Send + 'static,
{
    Arc::new(move |request| Box::pin(handler(request)))
}

/// [`HandlerFn`] taşıyan [`WebhookReceiver`] uygulaması.
#[derive(Clone)]
pub struct FnWebhookReceiver {
    route: String,
    handler: HandlerFn,
}

impl FnWebhookReceiver {
    /// Yol + fonksiyon.
    #[must_use]
    pub fn new(route: impl Into<String>, handler: HandlerFn) -> Self {
        Self {
            route: route.into(),
            handler,
        }
    }
}

#[async_trait]
impl WebhookReceiver for FnWebhookReceiver {
    fn route(&self) -> &str {
        &self.route
    }

    async fn handle(&self, request: WebhookRequest) -> Result<WebhookResponse, GatewayError> {
        (self.handler)(request).await
    }
}

/// Yol önekine göre dağıtan dispatcher.
///
/// Eşleşme: `path == route || path.starts_with("{route}/")`; kök `"/"`
/// her şeyi yakalar. İlk kayıt kazanır (önek çakışması varsa spesifik
/// önce mount edilmelidir).
#[derive(Default)]
pub struct WebhookDispatcher {
    mounted: std::sync::RwLock<Vec<(String, HandlerFn)>>,
}

impl WebhookDispatcher {
    /// Boş dispatcher.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Alıcı mount eder.
    pub fn mount<R: WebhookReceiver + 'static>(&self, receiver: R) {
        let route = normalize_route(receiver.route());
        self.mount_handler(route, handler_from_receiver(receiver));
    }

    /// Fonksiyon mount eder.
    pub fn mount_fn(&self, route: impl Into<String>, handler: HandlerFn) {
        self.mount_handler(normalize_route(&route.into()), handler);
    }

    fn mount_handler(&self, route: String, handler: HandlerFn) {
        match self.mounted.write() {
            Ok(mut mounted) => mounted.push((route, handler)),
            Err(_) => tracing::error!("dispatcher mount kilidi zehirlendi"),
        }
    }

    /// Mountlu yollar (mount sırasıyla).
    #[must_use]
    pub fn routes(&self) -> Vec<String> {
        match self.mounted.read() {
            Ok(mounted) => mounted.iter().map(|(route, _)| route.clone()).collect(),
            Err(_) => Vec::new(),
        }
    }

    /// İsteği uygun alıcıya dağıtır; eşleşme yoksa 404, alıcı hatası 500.
    pub async fn dispatch(&self, request: WebhookRequest) -> WebhookResponse {
        let handler = match self.mounted.read() {
            Ok(mounted) => mounted
                .iter()
                .find(|(route, _)| matches_route(route, &request.path))
                .map(|(_, handler)| Arc::clone(handler)),
            Err(_) => None,
        };
        let Some(handler) = handler else {
            return WebhookResponse::not_found();
        };
        match handler(request).await {
            Ok(response) => response,
            Err(error) => WebhookResponse::server_error(error),
        }
    }
}

/// Alıcıyı [`HandlerFn`]'e projekte eder (dispatcher içinde dyn gecikmeli
/// çağrı için).
fn handler_from_receiver<R: WebhookReceiver + 'static>(receiver: R) -> HandlerFn {
    let receiver = Arc::new(receiver);
    Arc::new(move |request| {
        let receiver = Arc::clone(&receiver);
        Box::pin(async move { receiver.handle(request).await })
    })
}

/// Yol normalize: sondaki `/` budanır; kök `/` kalır.
fn normalize_route(route: &str) -> String {
    if route.len() > 1 {
        route.trim_end_matches('/').to_owned()
    } else {
        "/".to_owned()
    }
}

/// `path`, `route` altında mı?
fn matches_route(route: &str, path: &str) -> bool {
    if route == "/" {
        return true;
    }
    path == route || path.starts_with(&format!("{route}/"))
}

/// Yaygın doğrulama: gövde JSON olmalı.
pub(crate) fn parse_json_body(
    request: &WebhookRequest,
) -> Result<serde_json::Value, WebhookResponse> {
    serde_json::from_slice(&request.body).map_err(WebhookResponse::server_error)
}

/// Telegram webhook alıcısı: `X-Telegram-Bot-Api-Secret-Token` doğrular,
/// update'i normalize edip kanala yazar. Her durumda 200 döner (Telegram
/// tekrar denemeden vazgeçsin).
#[derive(Clone)]
pub struct TelegramWebhook {
    source: Arc<PushInboundSource>,
    secret_token: Option<String>,
}

impl TelegramWebhook {
    /// Alıcı; `secret_token` verilirse header doğrulaması zorunludur.
    #[must_use]
    pub fn new(source: Arc<PushInboundSource>, secret_token: Option<String>) -> Self {
        Self {
            source,
            secret_token,
        }
    }
}

#[async_trait]
impl WebhookReceiver for TelegramWebhook {
    fn route(&self) -> &str {
        "/hooks/telegram"
    }

    async fn handle(&self, request: WebhookRequest) -> Result<WebhookResponse, GatewayError> {
        if let Some(expected) = &self.secret_token
            && request.header("x-telegram-bot-api-secret-token") != Some(expected.as_str())
        {
            return Ok(WebhookResponse::unauthorized());
        }
        let update = match parse_json_body(&request) {
            Ok(value) => value,
            Err(response) => return Ok(response),
        };
        match crate::payload::telegram::parse(&update) {
            Ok(Some(message)) => match self.source.sender().send(message).await {
                Ok(()) => Ok(WebhookResponse::ok(r#"{"accepted":true}"#)),
                Err(_) => Ok(WebhookResponse::service_unavailable(
                    "inbound kuyruğu kapalı",
                )),
            },
            Ok(None) => Ok(WebhookResponse::ok(
                r#"{"accepted":false,"reason":"non-message update"}"#,
            )),
            Err(error) => Ok(WebhookResponse::server_error(error)),
        }
    }
}

/// Genel webhook alıcısı: `X-Hermes-Signature` HMAC doğrular, genel zarfı
/// normalize edip kanala yazar.
#[derive(Clone)]
pub struct GenericWebhook {
    source: Arc<PushInboundSource>,
    secret: Vec<u8>,
}

impl GenericWebhook {
    /// İmza zorunlu alıcı.
    #[must_use]
    pub fn new(source: Arc<PushInboundSource>, secret: impl Into<Vec<u8>>) -> Self {
        Self {
            source,
            secret: secret.into(),
        }
    }
}

#[async_trait]
impl WebhookReceiver for GenericWebhook {
    fn route(&self) -> &str {
        "/hooks/webhook"
    }

    async fn handle(&self, request: WebhookRequest) -> Result<WebhookResponse, GatewayError> {
        let Some(signature) = request.header(SIGNATURE_HEADER).map(str::to_owned) else {
            return Ok(WebhookResponse::unauthorized());
        };
        if !hmac::verify_hex_signature(&self.secret, &request.body, &signature) {
            return Ok(WebhookResponse::unauthorized());
        }
        let envelope = match parse_json_body(&request) {
            Ok(value) => value,
            Err(response) => return Ok(response),
        };
        match crate::payload::generic::parse(&envelope) {
            Ok(Some(message)) => match self.source.sender().send(message).await {
                Ok(()) => Ok(WebhookResponse::ok(r#"{"accepted":true}"#)),
                Err(_) => Ok(WebhookResponse::service_unavailable(
                    "inbound kuyruğu kapalı",
                )),
            },
            Ok(None) => Ok(WebhookResponse::ok(r#"{"accepted":false}"#)),
            Err(error) => Ok(WebhookResponse::server_error(error)),
        }
    }
}
