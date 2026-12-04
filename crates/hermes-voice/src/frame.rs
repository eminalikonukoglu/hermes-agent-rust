//! [`AudioFrame`] — ses hattının evrensel veri çıpası.
//!
//! Mono, 16-bit signed PCM; ham örnekler little-endian bayt dizisi olarak
//! taşınır (`Vec<u8>` — hizalama/saf serileştirme kaygısı yok). Zero-copy
//! hedefi Phase 2+ `Bytes` geçişine açık; v0'da `Vec` yeterlidir.

use serde::{Deserialize, Serialize};

/// Tek ses çerçevesi: mono 16-bit PCM örnekleri (little-endian baytlar).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AudioFrame {
    /// Örnekleme hızı (Hz, ör. 16_000).
    pub sample_rate: u32,
    /// Little-endian `i16` PCM örnekleri (her örnek 2 bayt).
    pub data: Vec<u8>,
}

impl AudioFrame {
    /// `i16` örnek dizisinden çerçeve kurar.
    #[must_use]
    pub fn from_i16(sample_rate: u32, samples: &[i16]) -> Self {
        let mut data = Vec::with_capacity(samples.len() * 2);
        for sample in samples {
            let bits = (*sample).to_le_bytes();
            data.push(bits[0]);
            data.push(bits[1]);
        }
        Self { sample_rate, data }
    }

    /// Çerçeve örneklerini `i16` dizisine çözer (bozuk boyut → kırpılır).
    #[must_use]
    pub fn to_i16(&self) -> Vec<i16> {
        self.data
            .chunks_exact(2)
            .map(|pair| i16::from_le_bytes([pair[0], pair[1]]))
            .collect()
    }

    /// Örnek sayısı (yarım örnek atılır).
    #[must_use]
    pub fn num_samples(&self) -> usize {
        self.data.len() / 2
    }

    /// Süre (milisaniye); `sample_rate == 0` → 0.
    #[must_use]
    pub fn duration_ms(&self) -> u64 {
        if self.sample_rate == 0 {
            return 0;
        }
        (u64::try_from(self.num_samples()).unwrap_or(u64::MAX) * 1_000)
            / u64::from(self.sample_rate)
    }

    /// Sessizlik çerçevesi üretir (sıfır örnekler).
    #[must_use]
    pub fn silence(sample_rate: u32, duration_ms: u32) -> Self {
        let sample_count = (u64::from(sample_rate) * u64::from(duration_ms) / 1_000) as usize;
        Self {
            sample_rate,
            data: vec![0u8; sample_count * 2],
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    #[test]
    fn i16_round_trip() {
        let samples: Vec<i16> = vec![0, 1, -1, i16::MAX, i16::MIN, 1234];
        let frame = AudioFrame::from_i16(16_000, &samples);
        assert_eq!(frame.num_samples(), 6);
        assert_eq!(frame.to_i16(), samples);
    }

    #[test]
    fn duration_math() {
        let frame = AudioFrame::from_i16(16_000, &vec![0i16; 16_000]);
        assert_eq!(frame.duration_ms(), 1_000);

        let silent = AudioFrame::silence(8_000, 250);
        assert_eq!(silent.num_samples(), 2_000);
        assert_eq!(silent.duration_ms(), 250);
        assert!(silent.data.iter().all(|byte| *byte == 0));
    }

    #[test]
    fn zero_sample_rate_is_safe() {
        let frame = AudioFrame {
            sample_rate: 0,
            data: vec![0, 0],
        };
        assert_eq!(frame.duration_ms(), 0);
    }
}
