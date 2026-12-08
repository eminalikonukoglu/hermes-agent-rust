//! Ses hattı: STT, TTS ve streaming (PLAN §1/§11 Voice).
//!
//! # Tasarım
//!
//! ```text
//! AudioFrame ──► SttEngine ──► Transcript ──► VoiceResponder ──► metin
//!                                                                    │
//!               AudioFrame ◄── TtsEngine ◄───────────────────────────┘
//! ```
//!
//! * [`frame::AudioFrame`] — mono 16-bit PCM ham örnekler (evrensel çıpa).
//! * [`wav::WavCodec`] — 16-bit PCM WAV yaz/oku, saf Rust (ek dep yok).
//! * [`stt::SttEngine`]/[`tts::TtsEngine`] — async-trait port'ları.
//!   Somut sürücüler: [`mock`] betikli sahteler (offline test, varsayılan
//!   kurulum) + feature `stt-http`/`tts-http` ile Whisper-uyumlu HTTP
//!   sürücüleri ([`http_stt`]/[`http_tts`]; crate-local reqwest pini).
//!   Ayrı crate'li ağır sürücüler (whisper-rs/yerel motor) Phase 4 hook'u.
//! * [`validate`] — PCM/WAV çıktı sözleşme denetimleri ([`ValidatedTts`]
//!   dekoratörü gerçek sürücüleri sarar; fail-closed).
//! * [`pipeline::VoicePipeline`] — uçtan uca akış (ayrıca `run_streaming`
//!   chunked giriş/çıkış), [`tokio_util::sync::CancellationToken`] ile her
//!   aşamada iptal edilebilir.
//!
//! API anahtarları yalnızca env/config'den okunur (somut sürücülerin
//! sorumluluğu); bu crate içinde kodlanmış secret yoktur.

#![forbid(unsafe_code)]
#![warn(missing_docs)]

pub mod error;
pub mod frame;
#[cfg(feature = "stt-http")]
pub mod http_stt;
#[cfg(feature = "tts-http")]
pub mod http_tts;
pub mod mock;
pub mod pipeline;
pub mod stt;
pub mod tts;
pub mod validate;
pub mod wav;

pub use error::VoiceError;
pub use frame::AudioFrame;
#[cfg(feature = "stt-http")]
pub use http_stt::{WhisperHttpConfig, WhisperHttpStream, WhisperHttpStt};
#[cfg(feature = "tts-http")]
pub use http_tts::{HttpTtsConfig, HttpTtsEngine, SpeechFormat};
pub use pipeline::{
    StaticResponder, StreamingSummary, StreamingTurn, VoiceExchange, VoicePipeline, VoiceResponder,
};
pub use stt::{SttEngine, SttStream, Transcript, TranscriptEvent};
pub use tts::{TtsChunk, TtsEngine};
pub use validate::{ValidatedTts, validate_frame, validate_wav_bytes, validate_wav_roundtrip};
pub use wav::WavCodec;
