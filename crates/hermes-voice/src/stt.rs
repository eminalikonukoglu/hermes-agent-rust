//! STT (Speech-to-Text) port sözleşmeleri.
//!
//! [`SttEngine`] hem toplu (`transcribe`) hem akışkan (`open_stream`) yüzey
//! sunar. Somut sürücüler Phase 3'te gelir; [`crate::mock::MockStt`] betikli
//! sahte uygulamasıyla offline test yapılır.

use async_trait::async_trait;
use serde::{Deserialize, Serialize};

use crate::error::VoiceError;
use crate::frame::AudioFrame;

/// Tanınan konuşmanın toplu sonucu.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Transcript {
    /// Düz metin.
    pub text: String,
    /// Algılanan dil (BCP-47; motor bildirmiyorsa `None`).
    pub language: Option<String>,
    /// Motor güveni (0.0–1.0; bildirmiyorsa `None`).
    pub confidence: Option<f32>,
}

impl Transcript {
    /// Yeni transkript.
    #[must_use]
    pub fn new(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            language: None,
            confidence: None,
        }
    }

    /// Dil/güven metadata ekler.
    #[must_use]
    pub fn with_meta(mut self, language: Option<String>, confidence: Option<f32>) -> Self {
        self.language = language;
        self.confidence = confidence;
        self
    }
}

/// Akıştan gelen kısmi/kesin tanıma olayı.
#[derive(Debug, Clone, PartialEq)]
pub enum TranscriptEvent {
    /// Ara hipotez (değişebilir).
    Partial {
        /// Şu ana kadarki metin.
        text: String,
    },
    /// Kesinleşen segment.
    Final {
        /// Segmentin tam metni.
        text: String,
    },
}

/// STT motoru port'u.
///
/// `open_stream` yeni akış oturumu açar; motorsuz/başarısız kurulum
/// [`VoiceError::Stt`] ile raporlanır.
#[async_trait]
pub trait SttEngine: Send + Sync {
    /// Toplu tanıma: çerçevenin tamamını transkribe eder.
    ///
    /// # Hatalar
    /// [`VoiceError::Stt`] — motor iç hatası.
    async fn transcribe(&self, audio: &AudioFrame) -> Result<Transcript, VoiceError>;

    /// Akış oturumu açar.
    ///
    /// # Hatalar
    /// [`VoiceError::Stt`] — oturum açılamadı.
    async fn open_stream(&self) -> Result<Box<dyn SttStream>, VoiceError>;
}

/// STT akış oturumu.
///
/// Tek tüketimlidir: `finish` sonrası oturum kapanmıştır
/// ([`VoiceError::StreamClosed`]).
#[async_trait]
pub trait SttStream: Send {
    /// Çerçeve besler; bu beslemede üretilen olayları döndürür.
    ///
    /// # Hatalar
    /// [`VoiceError::Stt`] / [`VoiceError::StreamClosed`].
    async fn feed(&mut self, frame: &AudioFrame) -> Result<Vec<TranscriptEvent>, VoiceError>;

    /// Akışı bitirir ve kesin transkripti döndürür.
    ///
    /// # Hatalar
    /// [`VoiceError::StreamClosed`] — ikinci çağrı.
    async fn finish(&mut self) -> Result<Transcript, VoiceError>;
}
