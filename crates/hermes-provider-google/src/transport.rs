//! Gemini `generateContent` HTTP transport: [`ModelProvider`] sözleşmesinin
//! somut hali.
//!
//! Sorumluluk sınırı (docs/04 §3) compatible transport ile aynıdır: transport
//! yalnızca wire dönüşümü + HTTP yapar; retry/fallback/health router
//! katmanındadır. Akış, spawn'lı bir pump göreviyle normalize edilmiş
//! [`StreamEvent`] dizisine çevrilerek [`EventStream`] olarak taşınır.
//!
//! Auth: `x-goog-api-key` başlığı. Anahtar her çağrıda env'den okunur
//! (dolaylı rotate desteği) veya açık anahtar verilir; anahtar yoksa başlık
//! hiç yazılmaz (sunucu 401 döner → taksonomide `Auth`).
//!
//! Secret redaction (§8): hata mesajlarına giren metinler, çözümlenen API
//! anahtarıyla kurulan [`SimpleSecretRedactor`] üzerinden maskelenir.

use anyhow::Result;
use async_trait::async_trait;
use futures::StreamExt;
use hermes_core::{
    CompletionRequest, CompletionResponse, EventStream, ModelProvider, ProviderCapabilities,
    StreamEvent,
};
use tokio::sync::mpsc;
use tracing::warn;

use hermes_provider_compatible::error::ProviderError;
use hermes_provider_compatible::profile::ProviderProfile;
use hermes_provider_compatible::redact::SimpleSecretRedactor;

use crate::stream::GeminiStreamNormalizer;
use crate::wire;

/// Non-stream istekler için istek başına toplam timeout
/// (docs/04 §4.1 limits.request_timeout_secs varsayılanı, compatible paritesi).
const REQUEST_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(120);

/// Bağlantı kurulum timeout'u (limits.connect_timeout_secs varsayılanı).
const CONNECT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

/// Akış olay kanalının tampon kapasitesi (compatible paritesi; pump
/// tüketici temposuna göre bloklanır — backpressure).
const STREAM_CHANNEL_CAPACITY: usize = 64;

/// Gemini API'ye karşı transport (`generateContent` + `streamGenerateContent`).
#[derive(Debug, Clone)]
pub struct GeminiTransport {
    provider_id: String,
    http: reqwest::Client,
    base_url: String,
    api_key_env: String,
    api_key_override: Option<String>,
    capabilities: ProviderCapabilities,
}

impl GeminiTransport {
    /// Profil için varsayılan HTTP istemcisiyle transport kurar; anahtar
    /// `api_key_env` adlı env değişkeninden her çağrıda okunur.
    #[must_use]
    pub fn new(profile: &ProviderProfile) -> Self {
        Self::with_client(profile, default_http_client())
    }

    /// Profil + dışarıdan verilmiş istemci (paylaşılan connection pool
    /// senaryosu).
    #[must_use]
    pub fn with_client(profile: &ProviderProfile, http: reqwest::Client) -> Self {
        Self {
            provider_id: profile.name.to_string(),
            http,
            base_url: profile.base_url.trim_end_matches('/').to_string(),
            api_key_env: profile.api_key_env.to_string(),
            api_key_override: None,
            capabilities: profile.capabilities,
        }
    }

    /// Açık API anahtarıyla transport kurar (test ve rotate senaryoları).
    /// `None` verilirse anahtar aranmaz ve `x-goog-api-key` hiç yazılmaz.
    #[must_use]
    pub fn with_api_key(profile: &ProviderProfile, api_key: Option<String>) -> Self {
        Self {
            api_key_override: api_key,
            ..Self::new(profile)
        }
    }

    /// Transport'un API kökünü değiştirir (proxy/gateway yönlendirme ve test
    /// senaryoları; profile `base_url` alanını ezen builder).
    #[must_use]
    pub fn with_base_url(mut self, base_url: impl Into<String>) -> Self {
        self.base_url = base_url.into().trim_end_matches('/').to_string();
        self
    }

    /// Transport'un konuştuğu API kökü.
    #[must_use]
    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    /// Env'den okunan API anahtarı değişkeninin adı.
    #[must_use]
    pub fn api_key_env(&self) -> &str {
        &self.api_key_env
    }

    /// Sınıflı hata taksonomisi döndüren non-stream tamamlama
    /// ([`ModelProvider::complete`] bunun [`anyhow`] sarmalısını sunar).
    ///
    /// # Hatalar
    /// Ağ hataları [`ProviderError::Network`]; 4xx/5xx gövde içeriğine göre
    /// taksonominin ilgili sınıfı ([`ProviderError::from_status`]).
    pub async fn complete_classified(
        &self,
        request: &CompletionRequest,
    ) -> Result<CompletionResponse, ProviderError> {
        let url = self.method_url(&request.model, "generateContent");
        let builder = self
            .prepare_post(&url, request, false)
            .timeout(REQUEST_TIMEOUT);
        let response = self.send_and_classify(builder).await?;
        let text = response
            .text()
            .await
            .map_err(|err| ProviderError::Network {
                message: format!("yanıt gövdesi okunamadı: {err}"),
            })?;
        let body: serde_json::Value =
            serde_json::from_str(&text).map_err(|_| ProviderError::Server {
                message: "başarılı yanıtta JSON gövdesi çözümlenemedi".to_string(),
                status: None,
            })?;
        wire::parse_response(&body)
    }

    /// Sınıflı hata taksonomisi döndüren akışkurulum
    /// ([`ModelProvider::stream`] bunun [`anyhow`] sarmalısını sunar).
    /// Akış başladıktan sonraki hatalar stream öğesi (`Err`) olarak akar.
    ///
    /// # Hatalar
    /// İstek gönderilemezse veya sunucu akış başlamadan hata dönerse
    /// [`ProviderError`] sınıfıyla.
    pub async fn stream_classified(
        &self,
        request: &CompletionRequest,
    ) -> Result<EventStream, ProviderError> {
        let url = self.method_url(&request.model, "streamGenerateContent");
        let builder = self.prepare_post(&url, request, true);
        let response = self.send_and_classify(builder).await?;
        Ok(spawn_pump(response))
    }

    /// Model-yöntem URL'i: `{base}/models/{model}:{method}`. Akışta SSE
    /// biçimi `alt=sse` sorgu parametresiyle seçilir.
    fn method_url(&self, model: &str, method: &str) -> String {
        let encoded = urlencoded_model(model);
        if method == "streamGenerateContent" {
            format!("{}/models/{}:{}?alt=sse", self.base_url, encoded, method)
        } else {
            format!("{}/models/{}:{}", self.base_url, encoded, method)
        }
    }

    /// Çözümlenen API anahtarı: önce açık override, sonra env (dolaylı
    /// rotate desteği — compatible paritesi).
    fn resolve_api_key(&self) -> Option<String> {
        self.api_key_override.clone().or_else(|| {
            std::env::var(&self.api_key_env)
                .ok()
                .filter(|value| !value.trim().is_empty())
        })
    }

    /// Secret redaction için candidate anahtarlar: override + env değeri.
    fn candidate_keys(&self) -> Vec<String> {
        let mut keys = Vec::new();
        if let Some(key) = &self.api_key_override {
            keys.push(key.clone());
        }
        if let Ok(env_key) = std::env::var(&self.api_key_env) {
            keys.push(env_key);
        }
        keys.retain(|key| key.chars().count() >= 4);
        keys
    }

    fn prepare_post(
        &self,
        url: &str,
        request: &CompletionRequest,
        stream: bool,
    ) -> reqwest::RequestBuilder {
        let body = wire::build_request_body(request, stream);
        let accept = if stream {
            "text/event-stream"
        } else {
            "application/json"
        };
        let mut builder = self
            .http
            .post(url)
            .header(reqwest::header::ACCEPT, accept)
            .json(&body);
        if let Some(key) = self.resolve_api_key() {
            builder = builder.header("x-goog-api-key", key);
        }
        builder
    }

    /// İsteği gönderir; başarısız durumları yanıt gövdesiyle sınıflandırır.
    /// Hata mesajı secret redaction'dan geçirilir (§8).
    async fn send_and_classify(
        &self,
        builder: reqwest::RequestBuilder,
    ) -> Result<reqwest::Response, ProviderError> {
        let response = builder.send().await?;
        let status = response.status();
        if !status.is_success() {
            let retry_after = hermes_provider_compatible::error::parse_retry_after(
                response.headers().get(reqwest::header::RETRY_AFTER),
            );
            let body = response.text().await.unwrap_or_default();
            let error = ProviderError::from_status(status.as_u16(), &body, retry_after);
            let redactor = SimpleSecretRedactor::new(self.candidate_keys());
            return Err(scrub_message(error, &redactor));
        }
        Ok(response)
    }
}

/// Model adını URL path segmentine güvenli hale getirir: `/` ve `:` dışı
/// sorunlu karakterler percent-encoding'e uğrar (Gemini model adları
/// `gemini-3.8-flash` / `models/gemini` biçiminde "/" ve ":" taşıyabilir;
/// `:` zaten yöntem ayıracı olduğundan yalnız path-safe karakterler korunur).
fn urlencoded_model(model: &str) -> String {
    model
        .chars()
        .map(|ch| match ch {
            'a'..='z' | 'A'..='Z' | '0'..='9' | '-' | '.' | '_' | '~' | '/' | ':' => ch.to_string(),
            other => format!("%{:02X}", u32::from(other)),
        })
        .collect()
}

/// Hata mesajındaki secret geçişlerini maskeler (taksonomi sınıfı korunur).
fn scrub_message(error: ProviderError, redactor: &SimpleSecretRedactor) -> ProviderError {
    match error {
        ProviderError::Auth { message } => ProviderError::Auth {
            message: redactor.scrub_text(&message),
        },
        ProviderError::RateLimited {
            message,
            retry_after,
        } => ProviderError::RateLimited {
            message: redactor.scrub_text(&message),
            retry_after,
        },
        ProviderError::InvalidRequest { message } => ProviderError::InvalidRequest {
            message: redactor.scrub_text(&message),
        },
        ProviderError::ContextOverflow { message } => ProviderError::ContextOverflow {
            message: redactor.scrub_text(&message),
        },
        ProviderError::Server { message, status } => ProviderError::Server {
            message: redactor.scrub_text(&message),
            status,
        },
        ProviderError::Network { message } => ProviderError::Network {
            message: redactor.scrub_text(&message),
        },
    }
}

fn default_http_client() -> reqwest::Client {
    reqwest::Client::builder()
        .user_agent(concat!("hermes-rust/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(CONNECT_TIMEOUT)
        .build()
        .unwrap_or_else(|err| {
            warn!(error = %err, "varsayılan HTTP istemcisi kurulamadı; standart istemciye düşülüyor");
            reqwest::Client::new()
        })
}

/// SSE gövdesini normalize edilmiş [`StreamEvent`]lere çevirip kanaldan
/// geçiren pump görevi (compatible `transport.rs::spawn_pump` pattern'inin
/// Gemini normalizatörüne uyarlanmış hali). Dönen [`EventStream`] kanalın
/// üzerinde ince bir adaptördür: alıcı düşerse pump çıkar ve bağlantı
/// reqwest ile abort edilir.
fn spawn_pump(response: reqwest::Response) -> EventStream {
    let (sender, receiver) = mpsc::channel::<Result<StreamEvent>>(STREAM_CHANNEL_CAPACITY);
    tokio::spawn(async move {
        let mut normalizer = GeminiStreamNormalizer::new();
        let mut body_stream = response.bytes_stream();
        let mut fatal: Option<ProviderError> = None;

        loop {
            match body_stream.next().await {
                Some(Ok(bytes)) => match normalizer.feed(&bytes) {
                    Ok(events) => {
                        let mut aborted = false;
                        for event in events {
                            if sender.send(Ok(event)).await.is_err() {
                                // Alıcı düşürüldü → iptal: pump çıkar,
                                // response/gövde düşer, reqwest isteği kesilir.
                                aborted = true;
                                break;
                            }
                        }
                        if aborted {
                            break;
                        }
                    }
                    Err(err) => {
                        fatal = Some(err);
                        break;
                    }
                },
                Some(Err(err)) => {
                    fatal = Some(ProviderError::from(err));
                    break;
                }
                None => break,
            }
        }

        if fatal.is_none() {
            match normalizer.finish() {
                Ok(events) => {
                    for event in events {
                        if sender.send(Ok(event)).await.is_err() {
                            break;
                        }
                    }
                }
                Err(err) => fatal = Some(err),
            }
        }

        if let Some(err) = fatal {
            warn!(error = %err, "provider akışı hatayla sonlandı");
            // Kapanış hatası tek `Err` öğesi olarak akar (çekirdek sözleşme:
            // ilk olaydan sonraki hatalar stream öğeleriyle taşınır).
            let _ = sender.send(Err(anyhow::Error::new(err))).await;
        }
        // sender düşer → kanal kapanır → EventStream biter.
    });

    Box::pin(futures::stream::unfold(receiver, |mut rx| async move {
        rx.recv().await.map(|item| (item, rx))
    }))
}

#[async_trait]
impl ModelProvider for GeminiTransport {
    fn id(&self) -> &str {
        &self.provider_id
    }

    fn capabilities(&self) -> ProviderCapabilities {
        self.capabilities
    }

    async fn complete(&self, request: &CompletionRequest) -> Result<CompletionResponse> {
        self.complete_classified(request).await.map_err(Into::into)
    }

    async fn stream(&self, request: &CompletionRequest) -> Result<EventStream> {
        self.stream_classified(request).await.map_err(Into::into)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    fn profile() -> ProviderProfile {
        hermes_provider_compatible::profile::ProviderProfile {
            name: "gemini",
            base_url: "https://generativelanguage.googleapis.com/v1beta/",
            default_model: "gemini-3.8-flash",
            api_key_env: "GEMINI_API_KEY",
            capabilities: ProviderCapabilities::default(),
        }
    }

    #[test]
    fn method_urls_join_base_model_and_verb() {
        let transport = GeminiTransport::with_api_key(&profile(), Some("k".to_string()));
        assert_eq!(
            transport.method_url("gemini-3.8-flash", "generateContent"),
            "https://generativelanguage.googleapis.com/v1beta/models/gemini-3.8-flash:generateContent"
        );
        assert_eq!(
            transport.method_url("gemini-3.8-flash", "streamGenerateContent"),
            "https://generativelanguage.googleapis.com/v1beta/models/gemini-3.8-flash:streamGenerateContent?alt=sse"
        );
        assert_eq!(
            transport.method_url("models/gemini-3.8-flash", "generateContent"),
            "https://generativelanguage.googleapis.com/v1beta/models/models/gemini-3.8-flash:generateContent"
        );
    }

    #[test]
    fn urlencoded_model_escapes_unsafe_characters() {
        assert_eq!(urlencoded_model("gemini-3.8-flash"), "gemini-3.8-flash");
        assert_eq!(urlencoded_model("a b&c"), "a%20b%26c");
        // "/" ve ":" path-safe kabul edilir (alias/prefix senaryoları).
        assert_eq!(urlencoded_model("models/x:y"), "models/x:y");
    }

    #[test]
    fn base_url_is_trimmed_and_env_name_follows_profile() {
        let transport = GeminiTransport::new(&profile());
        assert_eq!(
            transport.base_url(),
            "https://generativelanguage.googleapis.com/v1beta"
        );
        assert_eq!(transport.api_key_env(), "GEMINI_API_KEY");
        assert_eq!(transport.id(), "gemini");
    }

    #[test]
    fn api_key_override_takes_precedence() {
        let transport = GeminiTransport::with_api_key(&profile(), Some("açık-anahtar".to_string()));
        assert_eq!(
            transport.resolve_api_key(),
            Some("açık-anahtar".to_string())
        );
    }
}
