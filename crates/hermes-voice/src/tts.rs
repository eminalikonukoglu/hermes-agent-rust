//! TTS (Text-to-Speech) port sözleşmeleri ve streaming chunk tipleri.
//!
//! [`TtsEngine::synthesize`] toplu üretim; [`TtsEngine::synthesize_chunks`]
//! akışkan üretim — bounded `mpsc` kanalı ADR 0002 backpressure kuralına
//! uyar (tüketici temposuna göre bloklanan üretici).

use async_trait::async_trait;
use tokio::sync::mpsc;

use crate::error::VoiceError;
use crate::frame::AudioFrame;

/// Akışkan TTS parçası: ses verisi + bitiş işareti.
#[derive(Debug, Clone, PartialEq)]
pub struct TtsChunk {
    /// Ses verisi (mono 16-bit PCM).
    pub frame: AudioFrame,
    /// Bu parça akışın sonu mu?
    pub last: bool,
}

/// TTS hata/veri taşıyıcısı (kanal öğesi).
pub type VoiceResult<T> = Result<T, VoiceError>;

/// TTS motoru port'u.
#[async_trait]
pub trait TtsEngine: Send + Sync {
    /// Toplu sentez: metni tek ses çerçevesine çevirir.
    ///
    /// `voice` motor-özik ses kimliği (None → motor varsayılanı).
    ///
    /// # Hatalar
    /// [`VoiceError::Tts`] — motor iç hatası.
    async fn synthesize(&self, text: &str, voice: Option<&str>) -> Result<AudioFrame, VoiceError>;

    /// Akışkan sentez: metni sıralı [`TtsChunk`] kanalına döker.
    ///
    /// Son parça `TtsChunk.last == true` taşır; kanal kapanışı da bitiştir.
    ///
    /// # Hatalar
    /// [`VoiceError::Tts`] — motor başlatılamadı.
    async fn synthesize_chunks(
        &self,
        text: &str,
        voice: Option<&str>,
    ) -> Result<mpsc::Receiver<VoiceResult<TtsChunk>>, VoiceError>;
}
