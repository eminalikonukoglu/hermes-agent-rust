//! OpenAI-uyumlu HTTP TTS sürücüsü (feature `tts-http`).
//!
//! # Wire sözleşmesi (docs/01-feature-parity.md §3.15 TTS)
//!
//! OpenAI `/v1/audio/speech` sözleşmesi temel alınır:
//!
//! ```text
//! POST {base_url}/audio/speech   Content-Type: application/json
//!   { "model": "...", "input": "...", "voice": "alloy"?,
//!     "response_format": "wav" | "pcm" }
//! → 200 binary (wav: 16-bit PCM WAV gövdesi; pcm: başlıksız 16-bit LE PCM)
//! ```
//!
//! `voice` `None` verilirse alan gönderilmez (sunucu varsayılanı); motor
//! düzeyinde [`HttpTtsConfig::voice`] tanımlıysa o kullanılır, çağrı düzeyi
//! önceliği kazanır.
//!
//! # Çıktı doğrulaması
//!
//! WAV yanıtlar [`crate::validate::validate_wav_bytes`] ile çözülüp sözleşmeye
//! sokulur (örnek hızı > 0, çift bayt uzunluğu); PCM yanıtları doğrudan
//! [`AudioFrame`] kurulup [`crate::validate::validate_frame`]'ten geçer. Geçersiz
//! gövde [`VoiceError::Tts`] ile fail-closed reddedilir (sessiz bozuk çıktı yok).
//!
//! # Akış kararı
//!
//! v0'da `/v1/audio/speech` yanıtı tek gövdede gelir; [`TtsEngine::synthesize_
//! chunks`] bu gövdeyi **tek** parça (`last = true`) olarak kanala taşır
//! (tüketicinin sözleşmesi korunur). Sunucu taraflı streaming Phase 4 hook'u.
//! [`crate::validate::ValidatedTts`] ile sarmak isteyen için motor zaten
//! doğrulama içerir; dekoratör ikinci katmandır (kompozisyonel).

use std::time::Duration;

use async_trait::async_trait;
use serde_json::{Value, json};
use tokio::sync::mpsc;

use crate::error::VoiceError;
use crate::frame::AudioFrame;
use crate::tts::{TtsChunk, TtsEngine, VoiceResult};
use crate::validate::{validate_frame, validate_wav_bytes};

/// Varsayılan istek zaman aşımı.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(30);

/// Varsayılan speech yolu (`base_url` soneki).
pub const SPEECH_PATH: &str = "/audio/speech";

/// Yanıt gövde biçimi.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpeechFormat {
    /// 16-bit PCM WAV gövdesi (başlık dahil; örnek hızı gövdeden okunur).
    Wav,
    /// Başlıksız 16-bit LE PCM; örnek hızı [`HttpTtsConfig::pcm_sample_rate`].
    Pcm,
}

impl SpeechFormat {
    /// Wire değerini döndürür (`response_format` alanı).
    #[must_use]
    pub fn as_wire(self) -> &'static str {
        match self {
            Self::Wav => "wav",
            Self::Pcm => "pcm",
        }
    }
}

/// [`HttpTtsEngine`] yapılandırması.
#[derive(Debug, Clone)]
pub struct HttpTtsConfig {
    /// Kök uç nokta (ör. `https://api.example.com/v1`); sonek otomatik eklenir.
    pub base_url: String,
    /// Motor/model adı (`model` alanı).
    pub model: String,
    /// Motor düzeyi varsayılan ses; `None` → alan gönderilmez.
    pub voice: Option<String>,
    /// Yanıt gövde biçimi (varsayılan WAV).
    pub response_format: SpeechFormat,
    /// PCM modunda zorlanan örnek hızı (WAV modunda gövdeden okunur).
    pub pcm_sample_rate: u32,
    /// İstek zaman aşımı.
    pub timeout: Duration,
    /// Bearer anahtarı; `None` → auth başlığı gönderilmez.
    pub api_key: Option<String>,
}

impl HttpTtsConfig {
    /// Yeni yapılandırma (WAV biçimi + 16 kHz PCM yedeği).
    #[must_use]
    pub fn new(base_url: impl Into<String>, model: impl Into<String>) -> Self {
        Self {
            base_url: base_url.into(),
            model: model.into(),
            voice: None,
            response_format: SpeechFormat::Wav,
            pcm_sample_rate: 16_000,
            timeout: DEFAULT_TIMEOUT,
            api_key: None,
        }
    }

    /// Yanıt biçimini değiştirir.
    #[must_use]
    pub fn with_format(mut self, format: SpeechFormat) -> Self {
        self.response_format = format;
        self
    }

    /// Motor düzeyi sesi ekler.
    #[must_use]
    pub fn with_voice(mut self, voice: impl Into<String>) -> Self {
        self.voice = Some(voice.into());
        self
    }

    /// Zaman aşımını değiştirir.
    #[must_use]
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// Bearer anahtarını ekler.
    #[must_use]
    pub fn with_api_key(mut self, api_key: impl Into<String>) -> Self {
        self.api_key = Some(api_key.into());
        self
    }

    /// Tam speech URL'i (`base_url` + sonek; sondaki `/` kırpılır).
    #[must_use]
    pub fn speech_url(&self) -> String {
        let base = self.base_url.trim_end_matches('/');
        format!("{base}{SPEECH_PATH}")
    }
}

/// OpenAI-uyumlu HTTP TTS motoru.
///
/// [`TtsEngine`] sözleşmesini `reqwest` üzerinden gerçekler; ağ hatası dahil
/// tüm arızalar [`VoiceError::Tts`] ile raporlanır.
#[derive(Debug, Clone)]
pub struct HttpTtsEngine {
    config: HttpTtsConfig,
    client: reqwest::Client,
}

impl HttpTtsEngine {
    /// Yapılandırmayla motor kurar.
    ///
    /// # Hatalar
    /// [`VoiceError::Tts`] — HTTP istemcisi kurulamazsa.
    pub fn new(config: HttpTtsConfig) -> Result<Self, VoiceError> {
        let client = reqwest::Client::builder()
            .timeout(config.timeout)
            .build()
            .map_err(|err| VoiceError::Tts(format!("HTTP istemcisi kurulamadı: {err}")))?;
        Ok(Self { config, client })
    }

    /// İstek gövdesini kurar (model/input/voice/response_format).
    fn request_body(&self, text: &str, voice: Option<&str>) -> Value {
        let mut body = json!({
            "model": self.config.model,
            "input": text,
            "response_format": self.config.response_format.as_wire(),
        });
        let chosen = voice.or(self.config.voice.as_deref());
        if let Some(voice) = chosen {
            body["voice"] = Value::from(voice);
        }
        body
    }

    /// Yanıt gövdesini [`AudioFrame`]'e çevirir (biçime göre çözüm + doğrulama).
    fn decode_body(&self, body: &[u8]) -> Result<AudioFrame, VoiceError> {
        match self.config.response_format {
            SpeechFormat::Wav => validate_wav_bytes(body),
            SpeechFormat::Pcm => {
                let frame = AudioFrame {
                    sample_rate: self.config.pcm_sample_rate,
                    data: body.to_vec(),
                };
                validate_frame(&frame)?;
                Ok(frame)
            }
        }
    }

    /// Sentez isteğini çalıştırır ve doğrulanmış çerçeve döndürür.
    async fn synthesize_once(
        &self,
        text: &str,
        voice: Option<&str>,
    ) -> Result<AudioFrame, VoiceError> {
        if text.is_empty() {
            return Err(VoiceError::Tts("sentezlenecek metin boş".to_owned()));
        }

        let mut request = self
            .client
            .post(self.config.speech_url())
            .json(&self.request_body(text, voice));
        if let Some(key) = &self.config.api_key {
            request = request.bearer_auth(key);
        }

        let response = request
            .send()
            .await
            .map_err(|err| VoiceError::Tts(format!("speech isteği başarısız: {err}")))?;

        let status = response.status();
        if !status.is_success() {
            let body = response
                .text()
                .await
                .unwrap_or_else(|_| "<gövde okunamadı>".to_owned());
            let snippet: String = body.chars().take(300).collect();
            return Err(VoiceError::Tts(format!("speech HTTP {status}: {snippet}")));
        }

        let bytes = response
            .bytes()
            .await
            .map_err(|err| VoiceError::Tts(format!("speech gövdesi okunamadı: {err}")))?;
        self.decode_body(&bytes)
    }
}

#[async_trait]
impl TtsEngine for HttpTtsEngine {
    async fn synthesize(&self, text: &str, voice: Option<&str>) -> Result<AudioFrame, VoiceError> {
        self.synthesize_once(text, voice).await
    }

    async fn synthesize_chunks(
        &self,
        text: &str,
        voice: Option<&str>,
    ) -> Result<mpsc::Receiver<VoiceResult<TtsChunk>>, VoiceError> {
        // v0: toplu yanıt tek parça olarak taşınır (bkz. modül belgesi akış kararı).
        let (tx, rx) = mpsc::channel(1);
        let result = self.synthesize_once(text, voice).await;
        tokio::spawn(async move {
            let item = match result {
                Ok(frame) => Ok(TtsChunk { frame, last: true }),
                Err(err) => Err(err),
            };
            let _ = tx.send(item).await;
        });
        Ok(rx)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use wiremock::matchers::{body_json, header, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    use super::*;
    use crate::wav::WavCodec;

    fn wav_body() -> Vec<u8> {
        WavCodec::encode(&AudioFrame::from_i16(24_000, &[10, -10, 20, -20]))
    }

    async fn mount_speech(server: &MockServer, template: ResponseTemplate) {
        Mock::given(method("POST"))
            .and(path("/audio/speech"))
            .respond_with(template)
            .mount(server)
            .await;
    }

    fn engine_at(url: String) -> HttpTtsEngine {
        HttpTtsEngine::new(HttpTtsConfig::new(url, "tts-1")).unwrap()
    }

    #[tokio::test]
    async fn synthesize_posts_json_and_decodes_wav() {
        let server = MockServer::start().await;
        mount_speech(
            &server,
            ResponseTemplate::new(200)
                .insert_header("content-type", "audio/wav")
                .set_body_bytes(wav_body()),
        )
        .await;

        let engine = engine_at(server.uri());
        let frame = engine.synthesize("selam dünya", None).await.unwrap();

        // Örnek hızı WAV başlığından okunur; veri korunur.
        assert_eq!(frame.sample_rate, 24_000);
        assert_eq!(frame.to_i16(), vec![10, -10, 20, -20]);

        let requests = server.received_requests().await.unwrap();
        let request = &requests[0];
        let body: Value = serde_json::from_slice(&request.body).unwrap();
        assert_eq!(body["model"], "tts-1");
        assert_eq!(body["input"], "selam dünya");
        assert_eq!(body["response_format"], "wav");
        assert!(body.get("voice").is_none(), "voice None ise gönderilmez");
        assert!(
            request.headers.get("authorization").is_none(),
            "anahtar yoksa auth başlığı gönderilmez"
        );
    }

    #[tokio::test]
    async fn voice_and_auth_are_forwarded_call_level_wins() {
        let expected_body = serde_json::json!({
            "model": "tts-1",
            "input": "çalış",
            "response_format": "wav",
            "voice": "nova",
        });
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/audio/speech"))
            .and(body_json(&expected_body))
            .and(header("authorization", "Bearer test-anahtar"))
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header("content-type", "audio/wav")
                    .set_body_bytes(wav_body()),
            )
            .mount(&server)
            .await;

        let engine = HttpTtsEngine::new(
            HttpTtsConfig::new(server.uri(), "tts-1")
                .with_voice("alloy")
                .with_api_key("test-anahtar"),
        )
        .unwrap();
        // Çağrı düzeyi voice, motor düzeyini ezer (nova beklenir).
        let frame = engine.synthesize("çalış", Some("nova")).await.unwrap();
        assert_eq!(frame.sample_rate, 24_000);
    }

    #[tokio::test]
    async fn pcm_format_uses_configured_sample_rate() {
        let server = MockServer::start().await;
        mount_speech(
            &server,
            ResponseTemplate::new(200)
                .insert_header("content-type", "audio/pcm")
                .set_body_bytes(vec![1, 0, 255, 255, 5, 0]),
        )
        .await;

        let engine = HttpTtsEngine::new(
            HttpTtsConfig::new(server.uri(), "tts-1").with_format(SpeechFormat::Pcm),
        )
        .unwrap();
        let frame = engine.synthesize("pcm", None).await.unwrap();
        assert_eq!(frame.sample_rate, 16_000, "PCM hızı config'den gelir");
        assert_eq!(frame.to_i16(), vec![1, -1, 5]);
    }

    #[tokio::test]
    async fn http_error_maps_to_tts_error() {
        let server = MockServer::start().await;
        mount_speech(
            &server,
            ResponseTemplate::new(429).set_body_string("rate limited"),
        )
        .await;
        let engine = engine_at(server.uri());
        let err = engine.synthesize("x", None).await.unwrap_err();
        match err {
            VoiceError::Tts(message) => {
                assert!(message.contains("429"), "{message}");
                assert!(message.contains("rate limited"), "{message}");
            }
            other => panic!("beklenmeyen hata: {other:?}"),
        }
    }

    #[tokio::test]
    async fn broken_wav_body_fails_closed() {
        let server = MockServer::start().await;
        mount_speech(
            &server,
            ResponseTemplate::new(200)
                .insert_header("content-type", "audio/wav")
                .set_body_bytes(b"bozuk-govde".to_vec()),
        )
        .await;
        let engine = engine_at(server.uri());
        assert!(matches!(
            engine.synthesize("x", None).await,
            Err(VoiceError::Wav(_))
        ));
    }

    #[tokio::test]
    async fn half_sample_pcm_fails_closed() {
        let server = MockServer::start().await;
        mount_speech(
            &server,
            ResponseTemplate::new(200).set_body_bytes(vec![1, 2, 3]), // yarım örnek
        )
        .await;
        let engine = HttpTtsEngine::new(
            HttpTtsConfig::new(server.uri(), "tts-1").with_format(SpeechFormat::Pcm),
        )
        .unwrap();
        assert!(matches!(
            engine.synthesize("x", None).await,
            Err(VoiceError::Tts(_))
        ));
    }

    #[tokio::test]
    async fn empty_text_is_rejected_without_request() {
        let engine = engine_at("http://127.0.0.1:9".to_owned());
        assert!(matches!(
            engine.synthesize("", None).await,
            Err(VoiceError::Tts(_))
        ));
    }

    #[tokio::test]
    async fn chunks_carry_single_last_chunk() {
        let server = MockServer::start().await;
        mount_speech(
            &server,
            ResponseTemplate::new(200)
                .insert_header("content-type", "audio/wav")
                .set_body_bytes(wav_body()),
        )
        .await;

        let engine = engine_at(server.uri());
        let mut rx = engine.synthesize_chunks("akış", None).await.unwrap();
        let mut flags = Vec::new();
        while let Some(chunk) = rx.recv().await {
            flags.push(chunk.unwrap().last);
        }
        assert_eq!(flags, vec![true], "v0 akışı tek parça + last=true");
    }

    #[test]
    fn speech_url_normalizes_trailing_slash() {
        let config = HttpTtsConfig::new("http://x:1/v1/", "m");
        assert_eq!(config.speech_url(), "http://x:1/v1/audio/speech");
    }
}
