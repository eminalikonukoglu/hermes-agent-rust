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
//! * [`stt::SttEngine`]/[`tts::TtsEngine`] — async-trait port'ları; somut
//!   sağlayıcı sürücüleri (Whisper/Lojbet/Borage…) Phase 3'te ayrı crate'ler
//!   olarak gelir. V0'da [`mock`] betikli sahteler offline test için var.
//! * [`pipeline::VoicePipeline`] — uçtan uca akış, [`tokio_util::sync::
//!   CancellationToken`] ile her aşamada iptal edilebilir.
//!
//! API anahtarları yalnızca env/config'den okunur (somut sürücülerin
//! sorumluluğu); bu crate içinde kodlanmış secret yoktur.

#![forbid(unsafe_code)]
#![warn(missing_docs)]

pub mod error;
pub mod frame;
pub mod mock;
pub mod pipeline;
pub mod stt;
pub mod tts;
pub mod wav;

pub use error::VoiceError;
pub use frame::AudioFrame;
pub use pipeline::{StaticResponder, VoiceExchange, VoicePipeline, VoiceResponder};
pub use stt::{SttEngine, SttStream, Transcript, TranscriptEvent};
pub use tts::{TtsChunk, TtsEngine};
pub use wav::WavCodec;
