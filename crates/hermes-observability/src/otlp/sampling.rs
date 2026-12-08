//! Oran tabanlı span örnekleme.
//!
//! Karar, span kimliğine FNV-1a hash'i uygulanıp sabit bir modülde
//! kıyaslanarak üretilir: **deterministik** (aynı kimlik hep aynı kararı
//! alır — testler ve yeniden koşumlar için) ve **kilit gerektirmez**.
//!
//! Kapsam notu: süreç-içi determinizmdir; çapraz-servis tutarlılığı için
//! W3C trace-context propagasyonu gerekir (Phase 5 kapsamı).

/// Örnekleme kararı.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SampleDecision {
    /// Kaydı tut, dışa aktar.
    RecordAndExport,
    /// Kaydı düşür (dışa aktarma yoluna hiç girmez).
    Drop,
}

/// Oran tabanlı örnekleme: `rate` 0.0 → hiçbiri, 1.0 → tamamı.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Sampler {
    /// Oranın milyonda biri (u64 karşılaştırma; float yok).
    micros: u64,
}

/// FNV-1a 64-bit (deterministik, hızlı, std-only).
const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;

/// Karar uzayı çözünürlüğü (milyonda bir).
const RESOLUTION: u64 = 1_000_000;

impl Sampler {
    /// `rate` değerini [0.0, 1.0] aralığına kırparak örnekleyici üretir.
    /// `NaN`/sonsuz değerler 0.0 sayılır (hiç örneklemeyen güvenli taraf).
    #[must_use]
    pub fn new(rate: f64) -> Self {
        let clamped = if rate.is_finite() {
            rate.clamp(0.0, 1.0)
        } else {
            0.0
        };
        let micros = (clamped * RESOLUTION as f64) as u64;
        Self { micros }
    }

    /// Span kimliği için örnekleme kararı.
    #[must_use]
    pub fn decide(&self, span_id: u64) -> SampleDecision {
        let mut hash = FNV_OFFSET;
        for byte in span_id.to_be_bytes() {
            hash ^= u64::from(byte);
            hash = hash.wrapping_mul(FNV_PRIME);
        }
        if hash % RESOLUTION < self.micros {
            SampleDecision::RecordAndExport
        } else {
            SampleDecision::Drop
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sinir_oranlari_deterministik() {
        let none = Sampler::new(0.0);
        let all = Sampler::new(1.0);
        for id in 0..1_000_u64 {
            assert_eq!(none.decide(id), SampleDecision::Drop);
            assert_eq!(all.decide(id), SampleDecision::RecordAndExport);
        }

        // Aynı kimlik hep aynı karar (determinizm).
        let half = Sampler::new(0.5);
        let first = half.decide(42);
        for _ in 0..100 {
            assert_eq!(half.decide(42), first);
        }
    }

    #[test]
    fn gecersiz_oranlar_guvenli_tarafa_duser() {
        // NaN/sonsuz → hiç örneklemeyen taraf (veri patlaması yok).
        assert_eq!(Sampler::new(f64::NAN).decide(1), SampleDecision::Drop);
        assert_eq!(Sampler::new(f64::INFINITY).decide(1), SampleDecision::Drop);
        // Aşan oranlar kırpılır.
        assert_eq!(Sampler::new(5.0).decide(1), SampleDecision::RecordAndExport);
        assert_eq!(Sampler::new(-1.0).decide(1), SampleDecision::Drop);
    }
}
