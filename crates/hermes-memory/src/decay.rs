//! Decay: yaş + erişim bazlı önem sönümlemesi.
//!
//! Tüm fonksiyonlar **pure**dur (I/O yok, `now` parametrelidir) — docs/06 §6
//! `MemoryPolicy::decay_score` sözleşmesinin deterministik v0 karşılığı.
//! Model:
//!
//! ```text
//! etkin_onem = onem * 0.5^(yaş_gün / yarı_ömür_gün)
//! pekiştirme = onem * (etkin_onem'den örtülen kaybın erişim oranı kadarı)
//! sonuc      = etkin_onem + (onem - etkin_onem) * erişim_oranı
//! ```
//!
//! * Yaş arttıkça skor monoton **azalır** (sönümleme).
//! * Erişim sayısı arttıkça skor monoton **artar** ama asla özgün önemi
//!   geçmez (pekiştirme tavanı).
//! * Erişim = retrieval `touch`'u; sık çağrılan bilgi yaşlanmaya karşı
//!   dayanıklılaşır.

use serde::{Deserialize, Serialize};

/// Decay davranış ayarları.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct DecayConfig {
    /// Yarı ömür (gün): bu yaşta sönümleme katsayısı 0.5 olur.
    pub half_life_days: f64,
    /// Erişim pekiştirmesinin doyum eşiği: bu erişim sayısında erişim oranı
    /// ~1.0'a yaklaşır.
    pub access_saturation: u64,
}

impl DecayConfig {
    /// Varsayılan profil: 30 gün yarı ömür (docs/06 §4.1 L2 ~90 günün
    /// sık-eğitim dengesi için kırpılmış v0 değeri), 8 erişimde doyum.
    #[must_use]
    pub const fn default_profile() -> Self {
        Self {
            half_life_days: 30.0,
            access_saturation: 8,
        }
    }
}

impl Default for DecayConfig {
    fn default() -> Self {
        Self::default_profile()
    }
}

/// Yaşa göre sönümleme katsayısı: `0.5^(yaş / yarı_ömür)`.
///
/// * `age_days = 0` → 1.0 (sönüm yok).
/// * `age_days = half_life_days` → 0.5.
/// * Negatif yaş (geleceğe damgalı kayıt) 1.0'dan taşmaz.
#[must_use]
pub fn decay_factor(age_days: f64, half_life_days: f64) -> f64 {
    if half_life_days <= 0.0 {
        // Geçersiz yarı ömür: sönümleme yok (fail-open burada güvenlidir;
        // sadece sönümün şiddeti etkilenir, veri silinmez).
        return 1.0;
    }
    let age = age_days.max(0.0);
    0.5f64.powf(age / half_life_days)
}

/// Erişim pekiştirme oranı: `ln(1+erişim) / ln(1+doyum)`, 0.0–1.0 aralığında
/// (doyumu aşan erişim 1.0'da kalır).
#[must_use]
pub fn access_reinforcement(access_count: u64, saturation: u64) -> f64 {
    if saturation == 0 {
        return 1.0;
    }
    let accesses = f64::from(u32::try_from(access_count).unwrap_or(u32::MAX));
    let sat = f64::from(u32::try_from(saturation).unwrap_or(u32::MAX));
    ((1.0 + accesses).ln() / (1.0 + sat).ln()).clamp(0.0, 1.0)
}

/// Yaş + erişim sönümlemesi uygulanmış etkin önem.
///
/// Monotonluk sözleşmesi (test edilebilir):
/// * Aynı `access_count` için yaş arttıkça **azalır**.
/// * Aynı yaş için erişim arttıkça **artar** ve `importance`'ı geçmez.
#[must_use]
pub fn effective_importance(
    importance: f64,
    age_days: f64,
    access_count: u64,
    config: &DecayConfig,
) -> f64 {
    let damped = importance * decay_factor(age_days, config.half_life_days);
    let reinforced = damped
        + (importance - damped) * access_reinforcement(access_count, config.access_saturation);
    reinforced.clamp(0.0, importance.max(0.0))
}

/// Bir decay (bakım) geçişinin raporu: arşivlenen kayıt sayıları.
///
/// Silme raporlanmaz çünkü v0'da silme yoktur — sadece durum geçişi
/// (docs/06 §4.1 "silme yok, arşivleme var").
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DecayReport {
    /// `expires_at`'ı geçmiş `Active` kayıt sayısı.
    pub expired: usize,
    /// TTL'i dolup arşivlenen `Candidate` kayıt sayısı.
    pub stale_candidates: usize,
}

impl DecayReport {
    /// Toplam arşivlenen kayıt.
    #[must_use]
    pub const fn total(&self) -> usize {
        self.expired + self.stale_candidates
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    #[test]
    fn factor_is_one_at_zero_age_and_half_at_half_life() {
        assert!((decay_factor(0.0, 30.0) - 1.0).abs() < 1e-12);
        assert!((decay_factor(30.0, 30.0) - 0.5).abs() < 1e-12);
        assert!((decay_factor(60.0, 30.0) - 0.25).abs() < 1e-12);
    }

    #[test]
    fn factor_is_monotonically_decreasing() {
        let mut prev = 2.0;
        for day in [0.0, 1.0, 7.0, 30.0, 90.0, 365.0] {
            let factor = decay_factor(day, 30.0);
            assert!(factor < prev, "gün {day}: {factor} ≥ {prev}");
            prev = factor;
        }
    }

    #[test]
    fn factor_handles_degenerate_inputs() {
        assert_eq!(decay_factor(10.0, 0.0), 1.0);
        assert_eq!(decay_factor(10.0, -5.0), 1.0);
        assert_eq!(decay_factor(-3.0, 30.0), 1.0); // geleceğe damgalı
    }

    #[test]
    fn reinforcement_is_zero_at_no_access_and_grows() {
        assert!(access_reinforcement(0, 8).abs() < 1e-12);
        assert!(access_reinforcement(8, 8) > 0.99);
        assert!(access_reinforcement(2, 8) < access_reinforcement(4, 8));
        assert!(access_reinforcement(100, 8) <= 1.0);
    }

    #[test]
    fn effective_importance_decays_with_age() {
        let config = DecayConfig::default_profile();
        let fresh = effective_importance(1.0, 0.0, 0, &config);
        // 90 gün = 3 yarı ömür → 0.5^3 = 0.125 (erişim yoksa).
        let old = effective_importance(1.0, 90.0, 0, &config);
        assert!(fresh > old);
        assert!((old - 0.125).abs() < 1e-9);
    }

    #[test]
    fn effective_importance_reinforced_by_access() {
        let config = DecayConfig::default_profile();
        let untouched = effective_importance(1.0, 60.0, 0, &config);
        let often_used = effective_importance(1.0, 60.0, 8, &config);
        assert!(often_used > untouched, "erişim sönümü telafi etmeli");
        assert!(often_used <= 1.0, "pekiştirme özgün önemi geçemez");
    }

    #[test]
    fn zero_importance_stays_zero() {
        let config = DecayConfig::default_profile();
        assert!(effective_importance(0.0, 10.0, 5, &config).abs() < 1e-12);
    }

    #[test]
    fn decay_report_totals_up() {
        let report = DecayReport {
            expired: 2,
            stale_candidates: 3,
        };
        assert_eq!(report.total(), 5);
        assert_eq!(
            DecayReport::default(),
            DecayReport {
                expired: 0,
                stale_candidates: 0
            }
        );
    }
}
