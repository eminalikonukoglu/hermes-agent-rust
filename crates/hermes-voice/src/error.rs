//! Ses hattı hata tipleri.

/// Crate yüzeyinin tek hata tipi.
#[derive(Debug, thiserror::Error)]
pub enum VoiceError {
    /// STT motoru hatası.
    #[error("STT hatası: {0}")]
    Stt(String),

    /// TTS motoru hatası.
    #[error("TTS hatası: {0}")]
    Tts(String),

    /// Yanıtlayıcı (agent köprüsü) hatası.
    #[error("yanıtlayıcı hatası: {0}")]
    Responder(String),

    /// WAV çözümleme/çözme hatası.
    #[error("WAV hatası: {0}")]
    Wav(String),

    /// Pipeline iptal edildi.
    #[error("iptal edildi")]
    Cancelled,

    /// Streaming oturumu kapandı (ikinci `finish` vb.).
    #[error("akış kapandı")]
    StreamClosed,

    /// Betikli mock'un senaryosu tükendi (test yardımcı hatası).
    #[error("betik tükendi")]
    ScriptExhausted,
}
