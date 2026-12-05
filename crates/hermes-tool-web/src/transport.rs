//! HTTP aktarım soyutlaması: fetch, search ve crawl'un paylaştığı tek
//! ağ katmanı. Testler mock [`HttpTransport`] ile gerçek ağa bağlanmaz;
//! üretimde [`ReqwestTransport`] kullanılır.
//!
//! Sınırlar burada uygulanır: bayt tabanlı gövde sınırı ([`MAX_PAGE_BYTES`]
//! tavanı, taşma `truncated` bayrağıyla bildirilir) ve toplam istek zaman
//! aşımı. Yönlendirme (redirect) limiti yalnızca `reqwest` tabanlı
//! gerçekleştirimde uygulanır (mock'ta yoktur).

use std::time::Duration;

use async_trait::async_trait;

use crate::error::WebToolError;

/// Tek bir sayfa gövdesi için üst sınır (bayt): 8 MiB.
pub const MAX_PAGE_BYTES: usize = 8 * 1024 * 1024;

/// Taşıma katmanının döndürdüğü sınırlı yanıt.
#[derive(Debug, Clone)]
pub struct BoundedResponse {
    /// HTTP durum kodu.
    pub status: u16,
    /// `Content-Type` başlığı (medya türü kısmı; parametreler temizlenmemiş).
    pub content_type: Option<String>,
    /// Sınıra kadar okunmuş gövde; kesilirse kuyruk atılır (baş korunur).
    pub body: String,
    /// Gövde `max_bytes` sınırına takıldıysa `true`.
    pub truncated: bool,
    /// Yönlendirmeler dahil nihai istek URL'si.
    pub final_url: String,
    /// Okunan toplam bayt (sınır öncesi).
    pub bytes: usize,
}

/// Yönlendirme (redirect) takibinin üst sınırı.
///
/// Gerekçe: `reqwest` yerleşik redirect politikasıyla `limited(n)` kullanılır;
/// bu sabit tool çağrılarında istemci kurulurken girmektedir (web sarma
/// döngülerine karşı 10 standart tavandır).
pub const MAX_REDIRECTS: usize = 10;

/// Tek yönlü HTTP GET aktarımı.
///
/// Amaç-bağımsız: search/fetch/crawl bu tek soyutlamayı paylaşır; egress
/// denetimi taşıma katmanının değil tool katmanının sorumluluğudur (politika
/// reddi [`ToolOutput::Denied`] ile model-dostu raporlanır).
#[async_trait]
pub trait HttpTransport: Send + Sync {
    /// `url`'ye GET isteği atar; gövdeyi `max_bytes` ile sınırlar.
    ///
    /// # Errors
    /// Ağ hatası, HTTP >= 400 veya aktarım arızası [`WebToolError`] olarak döner.
    async fn get_bounded(
        &self,
        url: &str,
        max_bytes: usize,
    ) -> Result<BoundedResponse, WebToolError>;
}

/// [`HttpTransport`] üretim gerçekleştirimi: `reqwest` + rustls.
///
/// - Yönlendirme: [`MAX_REDIRECTS`] ile sınırlı; sınır aşılırsa hata döner.
/// - Zaman aşımı: istek başına `timeout` (yanıt gövdesi okuması dahil).
/// - Gövde: `chunk()` döngüsüyle `max_bytes`'te kesilir; bellekte sınırsız
///   tampon oluşmaz.
pub struct ReqwestTransport {
    client: reqwest::Client,
}

impl ReqwestTransport {
    /// Verilen zaman aşımıyla taşıyıcı kurar.
    ///
    /// # Errors
    /// `reqwest::Client` kurulamadığında (TLS backend arızası) hata döner.
    pub fn new(timeout: Duration) -> Result<Self, WebToolError> {
        let client = reqwest::Client::builder()
            .timeout(timeout)
            .redirect(reqwest::redirect::Policy::limited(MAX_REDIRECTS))
            .user_agent(concat!("hermes-agent-web/", env!("CARGO_PKG_VERSION")))
            .build()
            .map_err(|err| WebToolError::Transport(err.to_string()))?;
        Ok(Self { client })
    }
}

#[async_trait]
impl HttpTransport for ReqwestTransport {
    async fn get_bounded(
        &self,
        url: &str,
        max_bytes: usize,
    ) -> Result<BoundedResponse, WebToolError> {
        let mut response = self
            .client
            .get(url)
            .send()
            .await
            .map_err(|err| WebToolError::Transport(err.to_string()))?;
        let status = response.status().as_u16();
        let final_url = response.url().to_string();
        let content_type = response
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned);

        if status >= 400 {
            return Err(WebToolError::HttpStatus {
                status,
                url: final_url,
            });
        }

        let mut body: Vec<u8> = Vec::with_capacity(max_bytes.min(64 * 1024));
        let mut truncated = false;
        let mut bytes = 0usize;
        // chunk() gövdeyi parça parça verir; sınır aşılınca okuma durdurulur.
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|err| WebToolError::Transport(err.to_string()))?
        {
            bytes = bytes.saturating_add(chunk.len());
            if body.len() < max_bytes {
                let remaining = max_bytes - body.len();
                let take = remaining.min(chunk.len());
                body.extend_from_slice(&chunk[..take]);
            }
            if body.len() >= max_bytes {
                truncated = true;
                break;
            }
        }
        Ok(BoundedResponse {
            status,
            content_type,
            body: String::from_utf8_lossy(&body).into_owned(),
            truncated,
            final_url,
            bytes,
        })
    }
}
