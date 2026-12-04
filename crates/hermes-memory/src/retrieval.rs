//! Hibrit retrieval skorlaması: keyword(FTS) + recency + importance füzyonu.
//!
//! docs/06 §7.2'nin v0 karşılığı: üç kanalın **ağırlıklı lineer füzyonu**.
//! Kanal skorları farklı dağılımlardan geldiği için her biri 0.0–1.0
//! aralığına normalize edilir; füzyon ve sıralama tamamen deterministiktir
//! (eşitlikte kimlik metni tie-break).
//!
//! Tüm fonksiyonlar pure'dur: zaman parametrelidir, I/O yoktur, aynı
//! girdi her zaman aynı sıralamayı üretir (test edilebilirlik sözleşmesi).

use serde::{Deserialize, Serialize};

/// Füzyon kanal ağırlıkları. Toplamları 1.0 olmak zorunda değildir ama
/// normun dışına çıkmak mutlak eşik yorumlamasını bozar; [`RetrievalWeights::default`]
/// toplamı 1.0 olan bir profil verir.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct RetrievalWeights {
    /// Keyword (FTS5) kanalı ağırlığı.
    pub keyword: f64,
    /// Recency (tazelik) kanalı ağırlığı.
    pub recency: f64,
    /// Importance (etkin önem) kanalı ağırlığı.
    pub importance: f64,
}

impl RetrievalWeights {
    /// Dengeli varsayılan profil: keyword ağırlıklı (docs/06 §4.1 L2 kanal
    /// önceliğine uygun), recency ikincil, importance üçüncül.
    #[must_use]
    pub const fn balanced() -> Self {
        Self {
            keyword: 0.5,
            recency: 0.3,
            importance: 0.2,
        }
    }

    /// Importance ağırlıklı profil: L3 fact sıralamalarında önem ve doğruluk
    /// öne geçer.
    #[must_use]
    pub const fn importance_heavy() -> Self {
        Self {
            keyword: 0.3,
            recency: 0.2,
            importance: 0.5,
        }
    }
}

impl Default for RetrievalWeights {
    fn default() -> Self {
        Self::balanced()
    }
}

/// SQLite FTS5 `bm25()` ham skoru (negatif; daha negatif = daha iyi eşleşme)
/// 0.0–1.0'a normalize eder: `1 / (1 + |bm25|)`.
///
/// * Kusursuz eşleşme (|bm25|→0) → 1.0'a yaklaşır.
/// * Zayıf eşleşme → 0.0'a düşer.
/// * Monoton: daha iyi bm25 her zaman daha yüksek skor verir.
#[must_use]
pub fn normalize_bm25(rank: f64) -> f64 {
    let magnitude = rank.abs();
    if !magnitude.is_finite() {
        return 0.0;
    }
    1.0 / (1.0 + magnitude)
}

/// Tazelik skoru: `0.5^(yaş_gün / yarı_ömür)` — [`crate::decay::decay_factor`]
/// ile aynı eğri, farklı anlama gelir: burada kanal skoru, decay'te önem
/// sönümü.
#[must_use]
pub fn recency_score(age_days: f64, half_life_days: f64) -> f64 {
    crate::decay::decay_factor(age_days, half_life_days)
}

/// Üç kanalın ağırlıklı füzyonu. Ağırlıklar negatifse kırpılır (0'a çekilir) —
/// negatif ağırlık sıralamayı tersine çevirir ve determinizmi bozar.
#[must_use]
pub fn fuse_scores(
    keyword: f64,
    recency: f64,
    importance: f64,
    weights: &RetrievalWeights,
) -> f64 {
    let w = RetrievalWeights {
        keyword: weights.keyword.max(0.0),
        recency: weights.recency.max(0.0),
        importance: weights.importance.max(0.0),
    };
    w.keyword * keyword + w.recency * recency + w.importance * importance
}

/// Füzyona giren tek aday: kanal skorları + sonuç.
#[derive(Debug, Clone, PartialEq)]
pub struct Candidate {
    /// Kayıt kimliği (tie-break anahtarı; metin sırası deterministiktir).
    pub id: String,
    /// Keyword kanalı skoru (0.0–1.0); FTS eşleşmesi yoksa 0.0.
    pub keyword: f64,
    /// Recency kanalı skoru (0.0–1.0).
    pub recency: f64,
    /// Importance kanalı skoru (0.0–1.0) — decay uygulanmış etkin önem.
    pub importance: f64,
}

impl Candidate {
    /// Yeni aday.
    #[must_use]
    pub fn new(id: impl Into<String>, keyword: f64, recency: f64, importance: f64) -> Self {
        Self {
            id: id.into(),
            keyword,
            recency,
            importance,
        }
    }

    /// Ağırlıklı füzyon skoru ([`fuse_scores`] ile aynı kural).
    #[must_use]
    pub fn fused(&self, weights: &RetrievalWeights) -> f64 {
        fuse_scores(self.keyword, self.recency, self.importance, weights)
    }
}

/// Füzyonlu sıralama: skor azalan, eşitlikte `id` artan (deterministik).
#[must_use]
pub fn rank_candidates(mut candidates: Vec<Candidate>, weights: &RetrievalWeights) -> Vec<(Candidate, f64)> {
    candidates.sort_by(|a, b| {
        let (sa, sb) = (a.fused(weights), b.fused(weights));
        sb.partial_cmp(&sa)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.id.cmp(&b.id))
    });
    candidates
        .into_iter()
        .map(|candidate| {
            let score = candidate.fused(weights);
            (candidate, score)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    #[test]
    fn bm25_normalization_is_monotonic_and_bounded() {
        assert!(normalize_bm25(0.0) > normalize_bm25(-1.0));
        assert!(normalize_bm25(-1.0) > normalize_bm25(-5.0));
        assert!((normalize_bm25(0.0) - 1.0).abs() < 1e-12);
        assert!(normalize_bm25(-100.0) < 0.01);
        assert!(normalize_bm25(f64::NAN) == 0.0);
        assert!((0.0..=1.0).contains(&normalize_bm25(-3.25)));
    }

    #[test]
    fn recency_uses_half_life_curve() {
        assert!((recency_score(0.0, 14.0) - 1.0).abs() < 1e-12);
        assert!((recency_score(14.0, 14.0) - 0.5).abs() < 1e-12);
        assert!(recency_score(30.0, 14.0) < recency_score(1.0, 14.0));
    }

    #[test]
    fn fusion_is_deterministic_fixture() {
        let weights = RetrievalWeights::balanced();
        // Sabit fixture: güçlü keyword + eski; zayıf keyword + taze.
        let old_match = Candidate::new("a", 0.8, 0.1, 0.5);
        let fresh_miss = Candidate::new("b", 0.0, 0.95, 0.5);
        let ranked = rank_candidates(vec![fresh_miss.clone(), old_match.clone()], &weights);

        assert_eq!(ranked[0].0.id, "a");
        assert_eq!(ranked[1].0.id, "b");
        // Skorlar da deterministik olarak hesaplanır.
        assert!((ranked[0].1 - (0.5 * 0.8 + 0.3 * 0.1 + 0.2 * 0.5)).abs() < 1e-12);
        assert!((ranked[1].1 - (0.3 * 0.95 + 0.2 * 0.5)).abs() < 1e-12);
    }

    #[test]
    fn ties_break_by_id_ascending() {
        let weights = RetrievalWeights::balanced();
        let c1 = Candidate::new("z-kanal", 0.5, 0.5, 0.5);
        let c2 = Candidate::new("a-kanal", 0.5, 0.5, 0.5);
        let ranked = rank_candidates(vec![c1, c2], &weights);
        assert_eq!(ranked[0].0.id, "a-kanal");
        assert_eq!(ranked[1].0.id, "z-kanal");
    }

    #[test]
    fn importance_heavy_profile_promotes_importance() {
        let balanced = RetrievalWeights::balanced();
        let heavy = RetrievalWeights::importance_heavy();
        let verified = Candidate::new("v", 0.0, 0.0, 0.9);
        let fresh_guess = Candidate::new("g", 0.0, 1.0, 0.2);

        assert!(verified.fused(&heavy) > fresh_guess.fused(&heavy));
        assert!(fresh_guess.fused(&balanced) > verified.fused(&balanced));
    }

    #[test]
    fn negative_weights_are_clamped() {
        let weights = RetrievalWeights {
            keyword: -1.0,
            recency: 0.3,
            importance: 0.2,
        };
        let candidate = Candidate::new("x", 1.0, 0.0, 0.0);
        // Negatif keyword ağırlığı sıralamayı ters çeviremez.
        assert!((candidate.fused(&weights) - 0.0).abs() < 1e-12);
    }
}
