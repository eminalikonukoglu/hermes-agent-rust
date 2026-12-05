//! Anthropic Messages HTTP transport: [`ModelProvider`] sözleşmesinin somut
//! hali.
//!
//! Sorumluluk sınırı (docs/04 §3) compatible transport ile aynıdır: transport
//! yalnızca wire dönüşümü + HTTP yapar; retry/fallback/health router
//! katmanındadır. Akış, spawn'lı bir pump göreviyle normalize edilmiş
//! [`StreamEvent`] dizisine çevrilerek [`EventStream`] olarak taşınır.
//!
//! Auth: Anthropic `Authorization: Bearer` KULLANMAZ — `x-api-key` başlığı +
//! zorunlu `anthropic-version` başlığı. Anahtar her çağrıda env'den okunur
//! (dolaylı rotate desteği) veya açık anahtar verilir; anahtar yoksa
//! `x-api-key` hiç yazılmaz (sunucu 401 döner → taksonomide `Auth`).
//!
//! Secret redaction (§8): hata mesajlarına giren metinler, çözümlenen API
//! anahtarıyla kurulan [`SimpleSecretRedactor`] üzerinden maskelenir —
//! provider hata gövdesi anahtarı yansıtırsa log/error yüzeyine sızmaz.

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

use crate::stream::AnthropicStreamNormalizer;
use crate::wire;

/// Messages API endpoint yolu; profil `base_url` sonuna eklenir.
const MESSAGES_PATH: &str = "/v1/messages";

/// Non-stream istekler için istek başına toplam timeout
/// (docs/04 §4.1 limits.request_timeout_secs varsayılanı, compatible paritesi).
const REQUEST_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(120);

/// Bağlantı kurulum timeout'u (limits.connect_timeout_secs varsayılanı).
const CONNECT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

/// Akış olay kanalının tampon kapasitesi (compatible paritesi; pump
/// tüketici temposuna göre bloklanır — backpressure).
const STREAM_CHANNEL_CAPACITY: usize = 64;

/// Anthropic Messages API'ye karşı transport.
#[derive(Debug, Clone)]
pub struct AnthropicTransport {
    provider_id: String,
    http: reqwest::Client,
    base_url: String,
    api_key_env: String,
    api_key_override: Option<String>,
    capabilities: ProviderCapabilities,
}

impl AnthropicTransport {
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
    /// `None` verilirse anahtar aranmaz ve `x-api-key` hiç yazılmaz.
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
        let builder = self.prepare_post(request, false).timeout(REQUEST_TIMEOUT);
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
        let builder = self.prepare_post(request, true);
        let response = self.send_and_classify(builder).await?;
        Ok(spawn_pump(response))
    }

    fn endpoint(&self) -> String {
        format!("{}{}", self.base_url, MESSAGES_PATH)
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
    /// Hata mesajlarına giren her metin bu listeyle maskelenir.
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

    fn prepare_post(&self, request: &CompletionRequest, stream: bool) -> reqwest::RequestBuilder {
        let body = wire::build_request_body(request, stream);
        let accept = if stream {
            "text/event-stream"
        } else {
            "application/json"
        };
        let mut builder = self
            .http
            .post(self.endpoint())
            .header(reqwest::header::ACCEPT, accept)
            .header("anthropic-version", wire::ANTHROPIC_VERSION)
            .json(&body);
        if let Some(key) = self.resolve_api_key() {
            builder = builder.header("x-api-key", key);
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
/// Anthropic normalizatörüne uyarlanmış hali). Dönen [`EventStream`] kanalın
/// üzerinde ince bir adaptördür: alıcı düşerse pump çıkar ve bağlantı
/// reqwest ile abort edilir.
fn spawn_pump(response: reqwest::Response) -> EventStream {
    let (sender, receiver) = mpsc::channel::<Result<StreamEvent>>(STREAM_CHANNEL_CAPACITY);
    tokio::spawn(async move {
        let mut normalizer = AnthropicStreamNormalizer::new();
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
impl ModelProvider for AnthropicTransport {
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

    use hermes_core::ProviderCapabilities;

    use super::*;

    fn profile() -> ProviderProfile {
        hermes_provider_compatible::profile::ProviderProfile {
            name: "anthropic",
            base_url: "https://api.anthropic.com/",
            default_model: "claude-sonnet-4-6",
            api_key_env: "ANTHROPIC_API_KEY",
            capabilities: ProviderCapabilities::default(),
        }
    }

    #[test]
    fn endpoint_joins_base_and_path_and_trims_slash() {
        let transport = AnthropicTransport::with_api_key(&profile(), Some("k".to_string()));
        assert_eq!(
            transport.endpoint(),
            "https://api.anthropic.com/v1/messages"
        );
        assert_eq!(transport.base_url(), "https://api.anthropic.com");
        assert_eq!(transport.api_key_env(), "ANTHROPIC_API_KEY");
    }

    #[test]
    fn api_key_override_takes_precedence() {
        let transport =
            AnthropicTransport::with_api_key(&profile(), Some("açık-anahtar".to_string()));
        assert_eq!(
            transport.resolve_api_key(),
            Some("açık-anahtar".to_string())
        );
    }

    #[test]
    fn identity_follows_profile_name() {
        let transport = AnthropicTransport::new(&profile());
        assert_eq!(transport.id(), "anthropic");
    }
}
