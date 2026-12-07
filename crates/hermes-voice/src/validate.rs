//! Ses çıktı doğrulaması: PCM çerçeveleri ve WAV gövdeleri için sözleşme
//! denetimleri (docs/01-feature-parity.md §3.15 — "output validation").
//!
//! [`TtsEngine`] gerçeklileri `(sample_rate, data)` çiftini üretir; bozuk
//! çıktı (sıfır örnek hızı, yarım örnek, boş gövde) aşağı hattaki WAV
//! yazıcılarını ve oynatıcıları sessizce bozar. Bu modül fail-closed
//! yardımcılar sunar: geçersiz çıktı [`VoiceError::Tts`] ile reddedilir.
//!
//! * [`validate_frame`] — PCM çerçeve sözleşmesi (mono, 16-bit LE).
//! * [`validate_wav_bytes`] — WAV gövdesini çözüp çerçeve sözleşmesine sokar.
//! * [`ValidatedTts`] — herhangi bir [`TtsEngine`] çıktısını doğrulayan
//!   dekoratör; gerçek sürücüler (HTTP/yerel) bununla sarılır, mock'a gerek
//!   yoktur (mock zaten kanonik üretir).

use crate::error::VoiceError;
use crate::frame::AudioFrame;
use crate::tts::{TtsChunk, TtsEngine, VoiceResult};
use crate::wav::WavCodec;

/// PCM çerçeve sözleşmesini denetler (mono, 16-bit LE, tanımlı örnek hızı).
///
/// # Hatalar
/// [`VoiceError::Tts`] — örnek hızı 0, boş gövde veya yarım örnek (tek sayı
/// bayt uzunluğu).
pub fn validate_frame(frame: &AudioFrame) -> Result<(), VoiceError> {
    if frame.sample_rate == 0 {
        return Err(VoiceError::Tts("örnek hızı 0 olamaz".to_owned()));
    }
    if frame.data.is_empty() {
        return Err(VoiceError::Tts("ses verisi boş".to_owned()));
    }
    if frame.data.len() % 2 != 0 {
        return Err(VoiceError::Tts(format!(
            "16-bit PCM verisi yarım örnek içeriyor (bayt: {})",
            frame.data.len()
        )));
    }
    Ok(())
}

/// WAV gövdesini çözler ve çerçeve sözleşmesine sokar (decode + validate).
///
/// # Hatalar
/// [`VoiceError::Wav`] — WAV imza/format/chunk hataları;
/// [`VoiceError::Tts`] — çözülen çerçeve sözleşmeyi bozarsa.
pub fn validate_wav_bytes(bytes: &[u8]) -> Result<AudioFrame, VoiceError> {
    let frame = WavCodec::decode(bytes)?;
    validate_frame(&frame)?;
    Ok(frame)
}

/// Gövde, WAV çözümlemesinden sonra ilk `encode` ile birebir yeniden üretilir
/// mı? (round-trip kanonu: kayıpsız kodlama kanıtı.)
///
/// # Hatalar
/// [`VoiceError::Wav`] / [`VoiceError::Tts`] — çözümleme veya sözleşme hatası;
/// round-trip uyuşmazlığı [`VoiceError::Wav`] olarak raporlanır.
pub fn validate_wav_roundtrip(bytes: &[u8]) -> Result<AudioFrame, VoiceError> {
    let frame = validate_wav_bytes(bytes)?;
    let reencoded = WavCodec::encode(&frame);
    if reencoded != bytes {
        return Err(VoiceError::Wav(
            "WAV round-trip uyuşmazlığı: yeniden kodlama farklı gövde üretti".to_owned(),
        ));
    }
    Ok(frame)
}

/// [`TtsEngine`] çıktısını her aşamada doğrulayan dekoratör.
///
/// Gerçek sürücülerin (HTTP, yerel motor) çıktısının aşağı hattı bozmaması
/// için: `synthesize` ve `synthesize_chunks` her parçada [`validate_frame`]
/// çağırır; geçersiz parça [`VoiceError::Tts`] olur.
#[derive(Debug, Clone)]
pub struct ValidatedTts<E> {
    inner: E,
}

impl<E: TtsEngine> ValidatedTts<E> {
    /// Motoru doğrulama katmanına sarar.
    #[must_use]
    pub fn new(inner: E) -> Self {
        Self { inner }
    }

    /// Sarılan motora doğrudan erişim (test/kayıt amaçlı).
    #[must_use]
    pub fn inner(&self) -> &E {
        &self.inner
    }

    /// Tek parçayı doğrular (`synthesize` ve chunk hattı ortak nokta).
    fn checked(frame: &AudioFrame) -> Result<(), VoiceError> {
        validate_frame(frame)
    }
}

#[async_trait::async_trait]
impl<E: TtsEngine + Send + Sync> TtsEngine for ValidatedTts<E> {
    async fn synthesize(&self, text: &str, voice: Option<&str>) -> Result<AudioFrame, VoiceError> {
        let frame = self.inner.synthesize(text, voice).await?;
        Self::checked(&frame)?;
        Ok(frame)
    }

    async fn synthesize_chunks(
        &self,
        text: &str,
        voice: Option<&str>,
    ) -> Result<tokio::sync::mpsc::Receiver<VoiceResult<TtsChunk>>, VoiceError> {
        let mut rx = self.inner.synthesize_chunks(text, voice).await?;
        let (tx, out_rx) = tokio::sync::mpsc::channel(rx.max_capacity().max(1));
        tokio::spawn(async move {
            while let Some(item) = rx.recv().await {
                let validated = match item {
                    Ok(chunk) => match Self::checked(&chunk.frame) {
                        Ok(()) => Ok(chunk),
                        Err(err) => Err(err),
                    },
                    Err(err) => Err(err),
                };
                let stop = validated.is_err();
                if tx.send(validated).await.is_err() || stop {
                    break;
                }
            }
        });
        Ok(out_rx)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use crate::mock::MockTts;

    #[test]
    fn valid_frames_pass_validation() {
        let frame = AudioFrame::silence(16_000, 10);
        validate_frame(&frame).unwrap();
    }

    #[test]
    fn invalid_frames_fail_with_clear_reason() {
        // Örnek hızı 0.
        let zero_rate = AudioFrame {
            sample_rate: 0,
            data: vec![0, 0],
        };
        assert!(matches!(
            validate_frame(&zero_rate),
            Err(VoiceError::Tts(_))
        ));

        // Boş gövde.
        let empty = AudioFrame {
            sample_rate: 16_000,
            data: vec![],
        };
        assert!(matches!(validate_frame(&empty), Err(VoiceError::Tts(_))));

        // Yarım örnek (tek sayı bayt).
        let half = AudioFrame {
            sample_rate: 16_000,
            data: vec![1, 2, 3],
        };
        let err = validate_frame(&half).unwrap_err();
        assert!(err.to_string().contains("yarım"), "{err}");
    }

    #[test]
    fn wav_validation_round_trips_codec_output() {
        let frame = AudioFrame::from_i16(22_050, &[5, -5, 300, -300]);
        let bytes = WavCodec::encode(&frame);

        // Kanonik kodlayıcı çıktısı round-trip kanonunu geçer.
        let decoded = validate_wav_roundtrip(&bytes).unwrap();
        assert_eq!(decoded, frame);

        // decode edilip validate edilen gövde de geçer.
        let decoded2 = validate_wav_bytes(&bytes).unwrap();
        assert_eq!(decoded2, frame);
    }

    #[test]
    fn wav_validation_rejects_garbage() {
        assert!(validate_wav_bytes(b"tamamen bozuk").is_err());
        // Stereo (format geçerli ama kanal 2) → Wav hatası.
        let mut bytes = WavCodec::encode(&AudioFrame::silence(8_000, 1));
        bytes[22] = 2;
        assert!(validate_wav_bytes(&bytes).is_err());
    }

    #[tokio::test]
    async fn validated_tts_passes_canonical_output_through() {
        let validated = ValidatedTts::new(MockTts::new());
        let frame = validated.synthesize("merhaba", None).await.unwrap();
        assert!(validate_frame(&frame).is_ok());
        assert_eq!(validated.inner().synthesized_texts(), vec!["merhaba"]);

        let mut rx = validated.synthesize_chunks("bir iki", None).await.unwrap();
        let mut seen_last = false;
        let mut count = 0;
        while let Some(chunk) = rx.recv().await {
            let chunk = chunk.unwrap();
            assert!(validate_frame(&chunk.frame).is_ok());
            seen_last |= chunk.last;
            count += 1;
        }
        assert!(seen_last, "son parça last=true olmalı");
        assert!(count >= 2);
    }

    /// Geçersiz çerçeve üreten sahte motor: dekoratör fail-closed davranışını
    /// doğrulamak için (gerçek sürücünün bozuk çıktısı model akışını zehirlememeli).
    #[derive(Debug, Clone)]
    struct BrokenTts {
        payload: Vec<u8>,
    }

    #[async_trait::async_trait]
    impl TtsEngine for BrokenTts {
        async fn synthesize(
            &self,
            _text: &str,
            _voice: Option<&str>,
        ) -> Result<AudioFrame, VoiceError> {
            Ok(AudioFrame {
                sample_rate: 16_000,
                data: self.payload.clone(),
            })
        }

        async fn synthesize_chunks(
            &self,
            _text: &str,
            _voice: Option<&str>,
        ) -> Result<tokio::sync::mpsc::Receiver<VoiceResult<TtsChunk>>, VoiceError> {
            let (tx, rx) = tokio::sync::mpsc::channel(4);
            let frame = AudioFrame {
                sample_rate: 16_000,
                data: self.payload.clone(),
            };
            tokio::spawn(async move {
                let _ = tx.send(Ok(TtsChunk { frame, last: true })).await;
                let _ = tx
                    .send(Ok(TtsChunk {
                        frame: AudioFrame {
                            sample_rate: 16_000,
                            data: vec![9, 9, 9], // yarım örnek
                        },
                        last: true,
                    }))
                    .await;
            });
            Ok(rx)
        }
    }

    #[tokio::test]
    async fn validated_tts_rejects_broken_synthesize_output() {
        let validated = ValidatedTts::new(BrokenTts {
            payload: vec![1, 2, 3],
        });
        assert!(matches!(
            validated.synthesize("x", None).await,
            Err(VoiceError::Tts(_))
        ));
    }

    #[tokio::test]
    async fn validated_tts_stops_stream_on_broken_chunk() {
        let validated = ValidatedTts::new(BrokenTts {
            payload: vec![0, 0],
        });
        let mut rx = validated.synthesize_chunks("x", None).await.unwrap();

        // İlk parça geçerli (2 bayt), ikinci yarım örnek → hatayla akış durur.
        let first = rx.recv().await.unwrap().unwrap();
        assert!(validate_frame(&first.frame).is_ok());
        assert!(
            rx.recv().await.is_some(),
            "bozuk parça hata öğesi olarak gelir"
        );
        let after = rx.recv().await;
        assert!(after.is_none(), "hata sonrası akış durmalı");
    }
}
