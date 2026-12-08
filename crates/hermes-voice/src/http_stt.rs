//! Whisper-uyumlu HTTP STT sürücüsü (feature `stt-http`).
//!
//! # Wire sözleşmesi (docs/01-feature-parity.md §3.15 STT)
//!
//! OpenAI `/v1/audio/transcriptions` sözleşmesi temel alınır (Groq, LocalAI,
//! faster-whisper-server ve whisper.cpp `--openai` modu aynı biçimi konuşur):
//!
//! ```text
//! POST {base_url}/audio/transcriptions  →  multipart/form-data
//!   file    : audio/wav (bu crate'in WavCodec çıktısı)
//!   model   : motor/model adı (ör. "whisper-1")
//!   language: opsiyonel (BCP-47)
//!   response_format = "json" (sabit)
//! → 200 {"text": "..."}
//! ```
//!
//! `base_url` kök uç noktadır (ör. `http://127.0.0.1:8080/v1`); `/audio/
//! transcriptions` soneki bu modül tarafından eklenir. API anahtarı kodlanmaz:
//! [`WhisperHttpConfig::api_key`] açık parametredir (env okuma çağıranın
//! sorumluluğudur — CLI/config katmanı).
//!
//! # Akış kararı
//!
//! Whisper transcriptions uç noktası toplu (batch) çalışır: [`WhisperHttpStt`]
//! `open_stream` ile açılan oturumda `feed` çağrılarındaki çerçeveleri bellekte
//! biriktirir ve `finish`'te **tek** istekle gönderir. `feed` `Ok(vec![])`
//! döndürür (ara hipotez sunucudan istenmez); kesin transkript tek yanıttan
//! gelir. Sunucu taraflı gerçek streaming (SSE) Phase 4 hook'u olarak belgelenir.
//!
//! # Hata eşlemesi
//!
//! HTTP 4xx/5xx → [`VoiceError::Stt`] (gövde ilk 300 karakter eklenir); zaman
//! aşımı/bağlantı hatası → [`VoiceError::Stt`]; `text` alanı eksik →
//! [`VoiceError::Stt`] (fail-closed: sessiz boş transkript yoktur).

use std::time::Duration;

use async_trait::async_trait;
use serde_json::Value;

use crate::error::VoiceError;
use crate::frame::AudioFrame;
use crate::stt::{SttEngine, SttStream, Transcript, TranscriptEvent};
use crate::wav::WavCodec;

/// Varsayılan istek zaman aşımı.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(30);

/// Varsayılan transcriptions yolu (`base_url` soneki).
pub const TRANSCRIPTIONS_PATH: &str = "/audio/transcriptions";

/// [`WhisperHttpStt`] yapılandırması.
#[derive(Debug, Clone)]
pub struct WhisperHttpConfig {
    /// Kök uç nokta (ör. `http://127.0.0.1:8080/v1`); sonek otomatik eklenir.
    pub base_url: String,
    /// Motor/model adı (`model` form alanı; ör. "whisper-1").
    pub model: String,
    /// Zorlanan dil (BCP-47); `None` → sunucu otomatik algılar.
    pub language: Option<String>,
    /// İstek zaman aşımı.
    pub timeout: Duration,
    /// Bearer anahtarı; `None` → auth başlığı gönderilmez.
    pub api_key: Option<String>,
}

impl WhisperHttpConfig {
    /// Yeni yapılandırma (zaman aşımı varsayılan).
    #[must_use]
    pub fn new(base_url: impl Into<String>, model: impl Into<String>) -> Self {
        Self {
            base_url: base_url.into(),
            model: model.into(),
            language: None,
            timeout: DEFAULT_TIMEOUT,
            api_key: None,
        }
    }

    /// Zaman aşımını değiştirir.
    #[must_use]
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// Dil kısıtını ekler (BCP-47).
    #[must_use]
    pub fn with_language(mut self, language: impl Into<String>) -> Self {
        self.language = Some(language.into());
        self
    }

    /// Bearer anahtarını ekler.
    #[must_use]
    pub fn with_api_key(mut self, api_key: impl Into<String>) -> Self {
        self.api_key = Some(api_key.into());
        self
    }

    /// Tam transcriptions URL'i (`base_url` + sonek; sondaki `/` kırpılır).
    #[must_use]
    pub fn transcriptions_url(&self) -> String {
        let base = self.base_url.trim_end_matches('/');
        format!("{base}{TRANSCRIPTIONS_PATH}")
    }
}

/// Whisper-uyumlu HTTP STT motoru.
///
/// [`SttEngine`] sözleşmesini `reqwest` üzerinden gerçekler; ağ hatası dahil
/// tüm arızalar [`VoiceError::Stt`] ile raporlanır.
#[derive(Debug, Clone)]
pub struct WhisperHttpStt {
    config: WhisperHttpConfig,
    client: reqwest::Client,
}

impl WhisperHttpStt {
    /// Yapılandırmayla motor kurar.
    ///
    /// # Hatalar
    /// [`VoiceError::Stt`] — HTTP istemcisi kurulamazsa (TLS backend hatası).
    pub fn new(config: WhisperHttpConfig) -> Result<Self, VoiceError> {
        let client = reqwest::Client::builder()
            .timeout(config.timeout)
            .build()
            .map_err(|err| VoiceError::Stt(format!("HTTP istemcisi kurulamadı: {err}")))?;
        Ok(Self { config, client })
    }

    /// Çerçeveyi WAV form part'ına çevirir (multipart `file` alanı).
    ///
    /// # Hatalar
    /// [`VoiceError::Stt`] — MIME adı reddedilirse (pratikte olmaz; API
    /// sözleşmesi gereği `Result` taşınır).
    fn file_part(audio: &AudioFrame) -> Result<reqwest::multipart::Part, VoiceError> {
        let bytes = WavCodec::encode(audio);
        reqwest::multipart::Part::bytes(bytes)
            .file_name("audio.wav")
            .mime_str("audio/wav")
            .map_err(|err| VoiceError::Stt(format!("form part MIME hatası: {err}")))
    }

    /// multipart form'u kurar (model/language/response_format + file).
    fn build_form(&self, audio: &AudioFrame) -> Result<reqwest::multipart::Form, VoiceError> {
        let mut form = reqwest::multipart::Form::new()
            .text("model", self.config.model.clone())
            .text("response_format", "json")
            .part("file", Self::file_part(audio)?);
        if let Some(language) = &self.config.language {
            form = form.text("language", language.clone());
        }
        Ok(form)
    }

    /// İsteği gönderir; 2xx yanıtta `text` alanını, aksi halde hata döndürür.
    async fn post_transcription(&self, audio: &AudioFrame) -> Result<String, VoiceError> {
        let mut request = self
            .client
            .post(self.config.transcriptions_url())
            .multipart(self.build_form(audio)?);
        if let Some(key) = &self.config.api_key {
            request = request.bearer_auth(key);
        }

        let response = request
            .send()
            .await
            .map_err(|err| VoiceError::Stt(format!("transcriptions isteği başarısız: {err}")))?;

        let status = response.status();
        let body = response
            .text()
            .await
            .map_err(|err| VoiceError::Stt(format!("yanıt gövdesi okunamadı: {err}")))?;
        if !status.is_success() {
            // Gövdeyi kırp (hata mesajı taşabilir; ilk 300 karakter yeter).
            let snippet: String = body.chars().take(300).collect();
            return Err(VoiceError::Stt(format!(
                "transcriptions HTTP {status}: {snippet}"
            )));
        }

        let value: Value = serde_json::from_str(&body)
            .map_err(|err| VoiceError::Stt(format!("transcriptions yanıtı JSON değil: {err}")))?;
        let text = value
            .get("text")
            .and_then(Value::as_str)
            .ok_or_else(|| VoiceError::Stt("transcriptions yanıtında 'text' alanı yok".to_owned()))?
            .to_owned();
        Ok(text)
    }
}

#[async_trait]
impl SttEngine for WhisperHttpStt {
    async fn transcribe(&self, audio: &AudioFrame) -> Result<Transcript, VoiceError> {
        let text = self.post_transcription(audio).await?;
        Ok(Transcript::new(text))
    }

    async fn open_stream(&self) -> Result<Box<dyn SttStream>, VoiceError> {
        // Client klonu iç bağlantı havuzunu paylaşır; oturum motorun bağımsız
        // bir kopyasıyla çalışır.
        Ok(Box::new(WhisperHttpStream {
            engine: self.clone(),
            buffered: Vec::new(),
            finished: false,
        }))
    }
}

/// [`WhisperHttpStt`] akış oturumu: `feed` çerçeveleri biriktirir,
/// `finish` tek toplu istek gönderir (bkz. modül belgesi akış kararı).
#[derive(Debug)]
pub struct WhisperHttpStream {
    engine: WhisperHttpStt,
    buffered: Vec<AudioFrame>,
    finished: bool,
}

impl WhisperHttpStream {
    /// Birikmiş çerçeveleri tek WAV çerçevesinde birleştirir (örnek hızlar aynı
    /// kabul edilir; ilk çerçevenin hızı taşınır).
    fn concat_frames(&self) -> AudioFrame {
        let sample_rate = self
            .buffered
            .first()
            .map_or(16_000, |first| first.sample_rate);
        let mut data = Vec::with_capacity(self.buffered.iter().map(|frame| frame.data.len()).sum());
        for frame in &self.buffered {
            data.extend_from_slice(&frame.data);
        }
        AudioFrame { sample_rate, data }
    }
}

#[async_trait]
impl SttStream for WhisperHttpStream {
    async fn feed(&mut self, frame: &AudioFrame) -> Result<Vec<TranscriptEvent>, VoiceError> {
        if self.finished {
            return Err(VoiceError::StreamClosed);
        }
        self.buffered.push(frame.clone());
        // Ara hipotez yok: toplu uç noktada feed yalnız biriktirir.
        Ok(Vec::new())
    }

    async fn finish(&mut self) -> Result<Transcript, VoiceError> {
        if self.finished {
            return Err(VoiceError::StreamClosed);
        }
        self.finished = true;
        let audio = self.concat_frames();
        let text = self.engine.post_transcription(&audio).await?;
        Ok(Transcript::new(text))
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use wiremock::matchers::{header, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    use super::*;

    fn tone_frame() -> AudioFrame {
        // 4 örnek = 8 bayt; WAV toplam 52 bayt (header + veri).
        AudioFrame::from_i16(16_000, &[100, -100, 200, -200])
    }

    fn engine_at(url: String) -> WhisperHttpStt {
        WhisperHttpStt::new(WhisperHttpConfig::new(url, "whisper-1")).unwrap()
    }

    async fn mount_ok(server: &MockServer) {
        Mock::given(method("POST"))
            .and(path("/audio/transcriptions"))
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header("content-type", "application/json")
                    .set_body_json(serde_json::json!({"text": "siparişim nerede"})),
            )
            .mount(server)
            .await;
    }

    #[tokio::test]
    async fn transcribe_posts_wav_multipart_and_parses_text() {
        let server = MockServer::start().await;
        mount_ok(&server).await;

        let engine = engine_at(server.uri());
        let transcript = engine.transcribe(&tone_frame()).await.unwrap();

        assert_eq!(transcript.text, "siparişim nerede");
        assert_eq!(transcript.language, None);
        assert_eq!(transcript.confidence, None);

        // İstek biçimi: multipart içinde WAV magic + model alanı beklenir.
        let requests = server.received_requests().await.unwrap();
        assert_eq!(requests.len(), 1);
        let body = String::from_utf8_lossy(&requests[0].body).into_owned();
        assert!(body.contains("RIFF"), "WAV gövdesi taşınmalı: {body}");
        assert!(
            body.contains("audio/wav"),
            "file part MIME'i audio/wav olmalı: {body}"
        );
        assert!(body.contains("whisper-1"), "model alanı taşınmalı: {body}");
        assert!(
            body.contains("response_format"),
            "response_format alanı taşınmalı: {body}"
        );
    }

    #[tokio::test]
    async fn language_and_auth_are_forwarded() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/audio/transcriptions"))
            .and(header("authorization", "Bearer test-anahtar"))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(serde_json::json!({"text": "merhaba"})),
            )
            .mount(&server)
            .await;

        let engine = WhisperHttpStt::new(
            WhisperHttpConfig::new(server.uri(), "whisper-1")
                .with_language("tr")
                .with_api_key("test-anahtar"),
        )
        .unwrap();
        let transcript = engine.transcribe(&tone_frame()).await.unwrap();
        assert_eq!(transcript.text, "merhaba");

        let requests = server.received_requests().await.unwrap();
        let body = String::from_utf8_lossy(&requests[0].body);
        assert!(body.contains("language"), "dil alanı taşınmalı: {body}");
        assert!(body.contains("tr"), "dil değeri taşınmalı: {body}");
    }

    #[tokio::test]
    async fn http_error_maps_to_stt_error_with_body_snippet() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/audio/transcriptions"))
            .respond_with(ResponseTemplate::new(500).set_body_string("sunucu patladı"))
            .mount(&server)
            .await;

        let engine = engine_at(server.uri());
        let err = engine.transcribe(&tone_frame()).await.unwrap_err();
        match err {
            VoiceError::Stt(message) => {
                assert!(
                    message.contains("500"),
                    "durum kodu raporlanmalı: {message}"
                );
                assert!(
                    message.contains("sunucu patladı"),
                    "yanıt gövdesi kırpılmış olarak taşınmalı: {message}"
                );
            }
            other => panic!("beklenmeyen hata: {other:?}"),
        }
    }

    #[tokio::test]
    async fn malformed_json_and_missing_text_fail_closed() {
        // JSON olmayan gövde.
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(200).set_body_string("<html>hayır</html>"))
            .mount(&server)
            .await;
        let engine = engine_at(server.uri());
        assert!(matches!(
            engine.transcribe(&tone_frame()).await,
            Err(VoiceError::Stt(_))
        ));

        // JSON var ama 'text' yok.
        let server2 = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({"nope": 1})))
            .mount(&server2)
            .await;
        let engine2 = engine_at(server2.uri());
        assert!(matches!(
            engine2.transcribe(&tone_frame()).await,
            Err(VoiceError::Stt(_))
        ));
    }

    #[tokio::test]
    async fn stream_buffers_feeds_and_flushes_once_on_finish() {
        let server = MockServer::start().await;
        mount_ok(&server).await;

        let engine = engine_at(server.uri());
        let mut stream = engine.open_stream().await.unwrap();

        // Feed'ler istek üretmez; boş olay listesi döner.
        let events = stream.feed(&tone_frame()).await.unwrap();
        assert!(events.is_empty());
        let events = stream.feed(&tone_frame()).await.unwrap();
        assert!(events.is_empty());
        assert_eq!(server.received_requests().await.unwrap().len(), 0);

        let transcript = stream.finish().await.unwrap();
        assert_eq!(transcript.text, "siparişim nerede");

        // Tek istek gönderildi; birikmiş iki çerçeve tek WAV'da.
        let requests = server.received_requests().await.unwrap();
        assert_eq!(requests.len(), 1);
        let body = String::from_utf8_lossy(&requests[0].body).into_owned();
        // 4 örnek × 2 çerçeve = 16 bayt PCM verisi (RIFF toplam 36+16=52+pad).
        assert!(body.contains("RIFF"));

        // Oturum kapandı: ikinci finish/feed StreamClosed.
        assert!(matches!(
            stream.finish().await,
            Err(VoiceError::StreamClosed)
        ));
        assert!(matches!(
            stream.feed(&tone_frame()).await,
            Err(VoiceError::StreamClosed)
        ));
    }

    #[tokio::test]
    async fn connection_error_maps_to_stt_error() {
        // Bağlanamayan port: bağlantı reddi hızlıdır; uzun zaman aşımı gerekmez.
        let engine = engine_at("http://127.0.0.1:9".to_owned());
        let started = std::time::Instant::now();
        let result = engine.transcribe(&tone_frame()).await;
        match result {
            Err(VoiceError::Stt(_)) => {}
            other => panic!("bağlantı hatası Stt olarak raporlanmalı: {other:?}"),
        }
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "bağlantı reddi hızlı olmalı"
        );
    }

    #[test]
    fn transcriptions_url_normalizes_trailing_slash() {
        let config = WhisperHttpConfig::new("http://x:1/v1/", "m");
        assert_eq!(
            config.transcriptions_url(),
            "http://x:1/v1/audio/transcriptions"
        );

        let bare = WhisperHttpConfig::new("http://x:1", "m");
        assert_eq!(bare.transcriptions_url(), "http://x:1/audio/transcriptions");
    }

    #[tokio::test]
    async fn wire_contract_sends_expected_multipart_fields() {
        // Wire sözleşme testi: multipart gövde `file`(WAV/RIFF) + `model` +
        // `response_format` alanlarını taşır. (Not: gövde ikili veri
        // içerdiğinden wiremock'un string tabanlı body matcher'ları UTF-8
        // çözümlemesi yüzünden eşleşmez; alanlar post-hoc doğrulanır.)
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/audio/transcriptions"))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(serde_json::json!({"text": "ok"})),
            )
            .mount(&server)
            .await;
        let engine = engine_at(server.uri());
        let transcript = engine.transcribe(&tone_frame()).await.unwrap();
        assert_eq!(transcript.text, "ok");

        let requests = server.received_requests().await.unwrap();
        let body = String::from_utf8_lossy(&requests[0].body);
        assert!(
            body.contains("name=\"file\""),
            "file part taşınmalı: {body}"
        );
        assert!(body.contains("RIFF"), "WAV gövdesi taşınmalı: {body}");
        assert!(
            body.contains("name=\"model\""),
            "model alanı taşınmalı: {body}"
        );
        assert!(
            body.contains("name=\"response_format\""),
            "response_format alanı taşınmalı: {body}"
        );
    }
}
