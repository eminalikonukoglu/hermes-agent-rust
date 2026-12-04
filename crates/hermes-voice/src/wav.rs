//! 16-bit PCM WAV yaz/oku — saf Rust, ek bağımlılık yok.
//!
//! Kapsam: mono, PCM (`format=1`), 16 bit. Kodlayıcı kanonik minimal
//! header yazar (RIFF/WAVE + `fmt ` + `data`); kod çözücü chunk gezgini
//! olup bilinmeyen chunk'ları ve `odd data` doldurma baytını atlar —
//! gerçek dünya recorder çıktılarıyla uyumlu.
//!
//! Kapsam dışı (Phase 3+): stereo, 8/24/32 bit, float, µ-law/a-law, extensible.

use crate::error::VoiceError;
use crate::frame::AudioFrame;

/// WAV kodlayıcı/çözücü.
#[derive(Debug, Clone, Copy, Default)]
pub struct WavCodec;

impl WavCodec {
    /// [`AudioFrame`] → 16-bit PCM WAV baytları.
    #[must_use]
    pub fn encode(frame: &AudioFrame) -> Vec<u8> {
        let data_len = frame.data.len() as u32;
        // 36 = 12 (RIFF/WAVE) + 24 (fmt) + 8 (data header); PCM bekleme yok.
        let riff_size = 36u32.wrapping_add(data_len);

        let mut out = Vec::with_capacity(44 + frame.data.len());
        out.extend_from_slice(b"RIFF");
        out.extend_from_slice(&riff_size.to_le_bytes());
        out.extend_from_slice(b"WAVE");
        out.extend_from_slice(b"fmt ");
        out.extend_from_slice(&16u32.to_le_bytes());
        out.extend_from_slice(&1u16.to_le_bytes()); // PCM
        out.extend_from_slice(&1u16.to_le_bytes()); // mono
        out.extend_from_slice(&frame.sample_rate.to_le_bytes());
        // byte_rate = sample_rate * channels * bits/8 = sr * 2
        out.extend_from_slice(&(frame.sample_rate * 2).to_le_bytes());
        out.extend_from_slice(&2u16.to_le_bytes()); // block_align
        out.extend_from_slice(&16u16.to_le_bytes()); // bits
        out.extend_from_slice(b"data");
        out.extend_from_slice(&data_len.to_le_bytes());
        out.extend_from_slice(&frame.data);
        out
    }

    /// WAV baytları → [`AudioFrame`].
    ///
    /// # Hatalar
    /// [`VoiceError::Wav`] — RIFF/WAVE imza, PCM/mono/16-bit kısıtı, kesik
    /// header veya `data` chunk'ı uyuşmazlıklarında.
    pub fn decode(bytes: &[u8]) -> Result<AudioFrame, VoiceError> {
        let err = |detail: &str| VoiceError::Wav(detail.to_owned());
        if bytes.len() < 12 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
            return Err(err("RIFF/WAVE imzası yok"));
        }
        let mut sample_rate: Option<u32> = None;
        let mut payload: Option<&[u8]> = None;

        let mut cursor = 12usize;
        while cursor + 8 <= bytes.len() {
            let chunk_id = &bytes[cursor..cursor + 4];
            let chunk_len = u32::from_le_bytes(
                bytes
                    .get(cursor + 4..cursor + 8)
                    .ok_or_else(|| err("kesik chunk header"))?
                    .try_into()
                    .map_err(|_| err("chunk header çözülemedi"))?,
            ) as usize;
            let body_start = cursor + 8;
            if body_start > bytes.len() {
                return Err(err("kesik chunk gövdesi"));
            }
            let body_end = (body_start + chunk_len).min(bytes.len());

            match chunk_id {
                b"fmt " if body_end - body_start >= 16 => {
                    let fmt = &bytes[body_start..body_end];
                    let format = u16::from_le_bytes([fmt[0], fmt[1]]);
                    let channels = u16::from_le_bytes([fmt[2], fmt[3]]);
                    let rate = u32::from_le_bytes([fmt[4], fmt[5], fmt[6], fmt[7]]);
                    let bits = u16::from_le_bytes([fmt[14], fmt[15]]);
                    if format != 1 {
                        return Err(err(&format!("PCM dışı format ({format})")));
                    }
                    if channels != 1 {
                        return Err(err(&format!("mono dışı kanal sayısı ({channels})")));
                    }
                    if bits != 16 {
                        return Err(err(&format!("16-bit dışı bit derinliği ({bits})")));
                    }
                    sample_rate = Some(rate);
                }
                b"data" => {
                    if body_end - body_start < chunk_len {
                        return Err(err("kesik data chunk'ı"));
                    }
                    payload = Some(&bytes[body_start..body_end]);
                }
                _ => {
                    // Bilinmeyen chunk: atla (LIST/fact/cue…).
                }
            }

            // Chunk'lar 2 bayt hizalı; tek sayı uzunlukta pad baytı.
            cursor = body_start + chunk_len + (chunk_len % 2);
        }

        let sample_rate = sample_rate.ok_or_else(|| err("fmt chunk'ı yok"))?;
        let data = payload.ok_or_else(|| err("data chunk'ı yok"))?;
        Ok(AudioFrame {
            sample_rate,
            data: data.to_vec(),
        })
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    #[test]
    fn round_trip() {
        let frame = AudioFrame::from_i16(44_100, &[1, -1, 32767, -32768, 100, -100]);
        let bytes = WavCodec::encode(&frame);
        assert_eq!(bytes.len(), 44 + frame.data.len());

        let decoded = WavCodec::decode(&bytes).unwrap();
        assert_eq!(decoded.sample_rate, 44_100);
        assert_eq!(decoded.data, frame.data);
        assert_eq!(decoded.to_i16(), frame.to_i16());
    }

    #[test]
    fn header_layout_is_canonical() {
        let bytes = WavCodec::encode(&AudioFrame::silence(8_000, 10)); // 80 örnek = 160 bayt
        assert_eq!(&bytes[0..4], b"RIFF");
        assert_eq!(&bytes[8..12], b"WAVE");
        assert_eq!(&bytes[12..16], b"fmt ");
        assert_eq!(&bytes[36..40], b"data");
        assert_eq!(
            u32::from_le_bytes(bytes[4..8].try_into().unwrap()),
            36 + 160
        );
        assert_eq!(u32::from_le_bytes(bytes[40..44].try_into().unwrap()), 160);
    }

    #[test]
    fn skips_unknown_chunks_and_padding() {
        let frame = AudioFrame::from_i16(16_000, &[7, 7]);
        let mut bytes = WavCodec::encode(&frame);
        // data'dan ÖNCE LIST chunk'ı ekle (tek sayı uzunluk → pad testi).
        let mut injected = Vec::new();
        injected.extend_from_slice(&bytes[..36]); // fmt'e kadar
        injected.extend_from_slice(b"LIST");
        injected.extend_from_slice(&3u32.to_le_bytes());
        injected.extend_from_slice(b"abc"); // gövde 3 bayt + 1 pad
        injected.push(0);
        injected.extend_from_slice(&bytes[36..]); // data...
        bytes = injected;

        let decoded = WavCodec::decode(&bytes).unwrap();
        assert_eq!(decoded.data, frame.data);
    }

    #[test]
    fn rejects_bad_signatures_and_formats() {
        // İmza yok.
        assert!(WavCodec::decode(b"RIFX....").is_err());
        // stereo.
        let mut bytes = WavCodec::encode(&AudioFrame::silence(8_000, 10));
        bytes[22] = 2; // channels = 2
        assert!(WavCodec::decode(&bytes).is_err());
        // 8 bit.
        let mut bytes = WavCodec::encode(&AudioFrame::silence(8_000, 10));
        bytes[34] = 8; // bits_per_sample
        assert!(WavCodec::decode(&bytes).is_err());
        // fmt yok (data'yı sil).
        let bytes = WavCodec::encode(&AudioFrame::silence(8_000, 10))[..36].to_vec();
        assert!(WavCodec::decode(&bytes).is_err());
    }
}
