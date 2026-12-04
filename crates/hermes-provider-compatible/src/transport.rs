//! OpenAI-uyumlu HTTP transport: [`ModelProvider`] sözleşmesinin somut hali.
//!
//! Sorumluluk sınırı (docs/04 §3): transport yalnızca wire dönüşümü + HTTP
//! yapar; retry/fallback/health router katmanındadır. Akış, spawn'lı bir pump
//! göreviyle normalize edilmiş [`StreamEvent`] dizisine çevrilerek [`EventStream`]
//! olarak taşınır (kanal üzerinden `anyhow::Result` — çekirdek sözleşme).
//!
//! İptal (basit seviye): dönen `EventStream` düşürüldüğünde kanal alıcısı da
//! düşer; pump bir sonraki `send`te kapanışı görür, yanıt gövdesi ve bağlantı
//! reqwest ile abort edilir. Trait sınırı `anyhow::Result` kullanır; sınıflı
//! hatalara ihtiyaç duyan üst katman hatayı [`ProviderError`]'a geri indirir
//! (`downcast_ref`) veya doğrudan `*_classified` inherent metodlarını çağırır.

use std::time::Duration;

use anyhow::Result;
use async_trait::async_trait;
use futures::StreamExt;
use tokio::sync::mpsc;
use tracing::warn;

use crate::error::ProviderError;
use crate::profile::ProviderProfile;
use crate::sse::StreamNormalizer;
use crate::types::{
    CompletionRequest, CompletionResponse, EventStream, ModelProvider, ProviderCapabilities,
    StreamEvent,
};
use crate::wire;

/// Non-stream istekler için istek başına toplam timeout
/// (docs/04 §4.1 limits.request_timeout_secs varsayılanı).
const REQUEST_TIMEOUT: Duration = Duration::from_secs(120);

/// Bağlantı kurulum timeout'u (limits.connect_timeout_secs varsayılanı).
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

/// Akış olay kanalının tampon kapasitesi. Pump, tüketici temposuna göre
/// bloklanır (backpressure).
const STREAM_CHANNEL_CAPACITY: usize = 64;

/// Chat completions endpoint yolu; profile `base_url` sonuna eklenir.
const CHAT_COMPLETIONS_PATH: &str = "/chat/completions";

/// OpenAI-uyumlu (`/chat/completions`) uçlara karşı tek transport.
///
/// Auth: `api_key_env` adlı env değişkeni her çağrıda okunur (dolaylı rotate
/// desteği) veya açık anahtar verilir. Anahtar yoksa Authorization başlığı
/// hiç yazılmaz (yerel uçlar: Ollama/LM Studio).
#[derive(Debug, Clone)]
pub struct CompatibleTransport {
    provider_id: String,
    http: reqwest::Client,
    base_url: String,
    api_key_env: String,
    api_key_override: Option<String>,
    capabilities: ProviderCapabilities,
}

impl CompatibleTransport {
    /// Profil için varsayılan HTTP istemcisiyle transport kurar.
    #[must_use]
    pub fn new(profile: &ProviderProfile) -> Self {
        Self::with_client(profile, default_http_client())
    }

    /// Profil + dışarıdan verilmiş istemci (paylaşılan connection pool senaryosu).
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

    /// Çalışma-zamanı endpoint'iyle transport kurar: config'ten türeyen genel
    /// OpenAI-uyumlu uçlar (xAI, DeepSeek, …) ve testler içindir. `api_key`
    /// `Some` ise Authorization açık anahtarla yazılır; `None` ise
    /// Authorization hiç yazılmaz (yerel uçlar).
    #[must_use]
    pub fn for_endpoint(
        base_url: impl Into<String>,
        api_key: Option<String>,
        capabilities: ProviderCapabilities,
    ) -> Self {
        Self {
            provider_id: "openai-compatible".to_string(),
            http: default_http_client(),
            base_url: base_url.into().trim_end_matches('/').to_string(),
            api_key_env: String::new(),
            api_key_override: api_key,
            capabilities,
        }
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
        let value: serde_json::Value =
            serde_json::from_str(&text).map_err(|_| ProviderError::Server {
                message: "başarılı yanıtta JSON gövdesi çözümlenemedi".to_string(),
                status: None,
            })?;
        wire::parse_response(&value)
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
        format!("{}{}", self.base_url, CHAT_COMPLETIONS_PATH)
    }

    fn auth_header_value(&self) -> Option<String> {
        let token = self.api_key_override.clone().or_else(|| {
            std::env::var(&self.api_key_env)
                .ok()
                .filter(|value| !value.trim().is_empty())
        })?;
        Some(format!("Bearer {token}"))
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
            .json(&body);
        if let Some(auth) = self.auth_header_value() {
            builder = builder.header(reqwest::header::AUTHORIZATION, auth);
        }
        builder
    }

    /// İsteği gönderir; başarısız durumları yanıt gövdesiyle sınıflandırır.
    async fn send_and_classify(
        &self,
        builder: reqwest::RequestBuilder,
    ) -> Result<reqwest::Response, ProviderError> {
        let response = builder.send().await?;
        let status = response.status();
        if !status.is_success() {
            let retry_after = crate::error::parse_retry_after(
                response.headers().get(reqwest::header::RETRY_AFTER),
            );
            let body = response.text().await.unwrap_or_default();
            return Err(ProviderError::from_status(
                status.as_u16(),
                &body,
                retry_after,
            ));
        }
        Ok(response)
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
/// geçiren pump görevi. Dönen [`EventStream`] kanalın üzerinde ince bir
/// adaptördür: alıcı düşerse pump çıkar ve bağlantı abort edilir.
fn spawn_pump(response: reqwest::Response) -> EventStream {
    let (sender, receiver) = mpsc::channel::<Result<StreamEvent>>(STREAM_CHANNEL_CAPACITY);
    tokio::spawn(async move {
        let mut normalizer = StreamNormalizer::new();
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
                        if aborted || normalizer.is_done() {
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

        if fatal.is_none() && !sender.is_closed() {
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
impl ModelProvider for CompatibleTransport {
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

    fn offline_capabilities() -> ProviderCapabilities {
        ProviderCapabilities {
            tool_calling: true,
            parallel_tool_calls: true,
            streaming_tool_calls: true,
            vision: false,
            audio_input: false,
            structured_output: false,
            prompt_caching: false,
            max_context_tokens: None,
        }
    }

    #[test]
    fn endpoint_joins_base_and_path() {
        let transport = CompatibleTransport::for_endpoint(
            "http://localhost:11434/v1/",
            None,
            offline_capabilities(),
        );
        assert_eq!(
            transport.endpoint(),
            "http://localhost:11434/v1/chat/completions"
        );
        assert_eq!(transport.base_url(), "http://localhost:11434/v1");
    }

    #[test]
    fn auth_prefers_override_then_env() {
        let transport = CompatibleTransport::for_endpoint(
            "http://localhost/v1",
            Some("explicit-key".to_string()),
            offline_capabilities(),
        );
        assert_eq!(
            transport.auth_header_value(),
            Some("Bearer explicit-key".to_string())
        );
        // api_key_env boşken env araması boş sonucu verir.
        assert_eq!(transport.api_key_env(), "");
    }

    #[test]
    fn identity_follows_profile_or_runtime_default() {
        let profiled = CompatibleTransport::new(&crate::profile::OPENAI_PROFILE);
        assert_eq!(profiled.id(), "openai");
        let runtime =
            CompatibleTransport::for_endpoint("http://localhost/v1", None, offline_capabilities());
        assert_eq!(runtime.id(), "openai-compatible");
    }
}
