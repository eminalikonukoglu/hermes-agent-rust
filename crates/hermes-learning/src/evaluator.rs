//! Outcome değerlendirme: tekrar sinyalleri ve yeniden kullanılabilirlik
//! kararı (docs/08-skills-learning.md §5 aşama 2–3, "deterministik" sahiplik).
//!
//! Kural tabanlı varsayılan ([`RuleBasedEvaluator`]) LLM'sizdir ve eşikleri
//! deterministiktir: aynı görev tipi ≥ eşik kadar **başarı** gördüyse taslak
//! adayı üretilir. Kullanıcı düzeltmesi ve başarısızlık her zaman taslağı
//! engeller (§6 "düzeltme asla tek başına karar verdirmez" + sad-path ilkesi).

use crate::outcome::{OutcomeRecord, UserFeedback};

/// Tek değerlendirme sinyali; `Evaluation.signals` listesine taşınır.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Signal {
    /// Görev tipi en az iki kez başarıyla tamamlandı.
    RepeatSuccess,
    /// Görev tipi ilk kez başarılı oldu (tek gözlem).
    FirstSuccess,
    /// Görev başarısız: öğrenme kanıtı değil, "nasıl başarısız olunduğu" anlatısı.
    Failure,
    /// Kullanıcı düzeltme sinyali verdi.
    UserCorrection,
}

/// Yeniden kullanılabilirlik kararı.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReusableVerdict {
    /// Tekrar sinyali tamam: skill taslağı üretilebilir.
    Reusable,
    /// Eşik/koşul sağlanmadı; gerekçe raporlanır ve hiçbir şey yazılmaz.
    NotYet {
        /// Neden taslağın üretilmediği (kullanıcıya gösterilir).
        reason: String,
    },
}

/// Değerlendirme çıktısı: sinyaller + karar (skorsuz, açıklanabilir model).
#[derive(Debug, Clone, PartialEq)]
pub struct Evaluation {
    /// Görev tipi anahtarı ([`OutcomeRecord::task_kind`]).
    pub task_kind: String,
    /// Anlık görev başarısı.
    pub success: bool,
    /// Aynı görev tipinin (bu kayıt dahil) toplam başarı sayısı.
    pub kind_success_count: usize,
    /// Gözlenen sinyaller.
    pub signals: Vec<Signal>,
    /// Taslak üretilir mi?
    pub verdict: ReusableVerdict,
}

/// Outcome evaluator sözleşmesi: `record` + geçmiş → değerlendirme.
///
/// `history` yalnız okunur; evaluator asla geçmişi değiştirmez (pipeline'ın
/// "eşik altındaysa hiçbir şey yazılmaz" invariant'ı).
pub trait OutcomeEvaluator {
    /// Kaydı geçmişle birlikte değerlendirir.
    fn evaluate(&self, record: &OutcomeRecord, history: &[OutcomeRecord]) -> Evaluation;
}

/// Kural tabanlı varsayılan evaluator: tekrar sinyalleri.
///
/// Kurallar (hepsi deterministik pattern match):
///
/// 1. Görev tipi = [`OutcomeRecord::task_kind`] (ilk sözcük normalizasyonu).
/// 2. Tip başına başarı sayısı = geçmişteki aynı-tip başarılar + bu kayıt.
/// 3. `RepeatSuccess` sinyali: sayaç ≥ 2. `Reusable`: sayaç ≥ eşik
///    (varsayılan 2 — "aynı görev tipi ≥2 başarı").
/// 4. Başarısızlık ve kullanıcı düzeltmesi taslağı her zaman engeller.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RuleBasedEvaluator {
    min_repeat_successes: usize,
}

impl RuleBasedEvaluator {
    /// Eşikli evaluator. Eşik 1'in altına düşürülürse 1'e sıkıştırılır
    /// (tek gözlemle skill üretimi `RepeatSuccess` sinyalini zaten almaz).
    #[must_use]
    pub fn new(min_repeat_successes: usize) -> Self {
        Self {
            min_repeat_successes: min_repeat_successes.max(1),
        }
    }

    /// Etkin eşik.
    #[must_use]
    pub fn min_repeat_successes(&self) -> usize {
        self.min_repeat_successes
    }
}

impl Default for RuleBasedEvaluator {
    /// Plan paritesi: varsayılan eşik 2 ("aynı görev tipi ≥2 başarı").
    fn default() -> Self {
        Self::new(2)
    }
}

impl OutcomeEvaluator for RuleBasedEvaluator {
    fn evaluate(&self, record: &OutcomeRecord, history: &[OutcomeRecord]) -> Evaluation {
        let task_kind = record.task_kind();
        let mut kind_success_count = usize::from(record.success);
        for past in history {
            if past.task_kind() == task_kind && past.success {
                kind_success_count += 1;
            }
        }

        let mut signals = Vec::new();
        if record.success {
            if kind_success_count >= 2 {
                signals.push(Signal::RepeatSuccess);
            } else {
                signals.push(Signal::FirstSuccess);
            }
        } else {
            signals.push(Signal::Failure);
        }

        let correction = record
            .user_feedback
            .as_ref()
            .is_some_and(UserFeedback::indicates_correction);
        if correction {
            signals.push(Signal::UserCorrection);
        }

        let verdict = if !record.success {
            ReusableVerdict::NotYet {
                reason: format!("görev başarısız; '{task_kind}' için yinelenen başarı kanıtı yok"),
            }
        } else if correction {
            ReusableVerdict::NotYet {
                reason:
                    "kullanıcı düzeltmesi sinyali var; taslak yerine mevcut skill yaması önerilir"
                        .to_owned(),
            }
        } else if kind_success_count >= self.min_repeat_successes {
            ReusableVerdict::Reusable
        } else {
            ReusableVerdict::NotYet {
                reason: format!(
                    "'{task_kind}' için {kind_success_count}/{} yinelenen başarı",
                    self.min_repeat_successes
                ),
            }
        };

        Evaluation {
            task_kind,
            success: record.success,
            kind_success_count,
            signals,
            verdict,
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use crate::outcome::OutcomeRecord;

    fn record(task: &str, success: bool, feedback: Option<UserFeedback>) -> OutcomeRecord {
        OutcomeRecord {
            task: task.to_owned(),
            transcript_digest: "digest".to_owned(),
            tool_calls: Vec::new(),
            success,
            user_feedback: feedback,
        }
    }

    #[test]
    fn vaka_1_ilk_basari_reusable_degil() {
        let evaluator = RuleBasedEvaluator::default();
        let evaluation = evaluator.evaluate(&record("extract data", true, None), &[]);
        assert_eq!(evaluation.signals, vec![Signal::FirstSuccess]);
        assert_eq!(
            evaluation.verdict,
            ReusableVerdict::NotYet {
                reason: "'extract' için 1/2 yinelenen başarı".to_owned(),
            }
        );
    }

    #[test]
    fn vaka_2_ayni_tip_ikinci_basari_reusable() {
        let evaluator = RuleBasedEvaluator::default();
        let history = vec![record("Extract invoice totals", true, None)];
        let evaluation = evaluator.evaluate(&record("extract data", true, None), &history);
        assert!(evaluation.signals.contains(&Signal::RepeatSuccess));
        assert_eq!(evaluation.kind_success_count, 2);
        assert_eq!(evaluation.verdict, ReusableVerdict::Reusable);
    }

    #[test]
    fn vaka_3_farkli_tipler_birlesmez() {
        let evaluator = RuleBasedEvaluator::default();
        let history = vec![record("split pdf", true, None)];
        // Aynı kelime değil: 'deploy' ≠ 'split' → sayaç 1 kalır.
        let evaluation = evaluator.evaluate(&record("deploy app", true, None), &history);
        assert_eq!(evaluation.kind_success_count, 1);
        assert_eq!(evaluation.signals, vec![Signal::FirstSuccess]);
    }

    #[test]
    fn vaka_4_basarisizlik_reusable_engeller() {
        let evaluator = RuleBasedEvaluator::default();
        let history = vec![
            record("extract data", true, None),
            record("extract data", true, None),
        ];
        let evaluation = evaluator.evaluate(&record("extract data", false, None), &history);
        assert!(evaluation.signals.contains(&Signal::Failure));
        assert!(!evaluation.signals.contains(&Signal::RepeatSuccess));
        assert!(matches!(evaluation.verdict, ReusableVerdict::NotYet { .. }));
    }

    #[test]
    fn vaka_5_implicit_duzeltme_engeller() {
        let evaluator = RuleBasedEvaluator::default();
        let history = vec![record("deploy app", true, None)];
        let record = record(
            "deploy app",
            true,
            Some(UserFeedback::Implicit {
                correction_detected: true,
            }),
        );
        let evaluation = evaluator.evaluate(&record, &history);
        assert!(evaluation.signals.contains(&Signal::UserCorrection));
        assert!(matches!(evaluation.verdict, ReusableVerdict::NotYet { .. }));
    }

    #[test]
    fn vaka_6_explicit_duzeltme_rating_karari_degistirmez() {
        let evaluator = RuleBasedEvaluator::default();
        let history = vec![
            record("deploy app", true, None),
            record("deploy app", true, None),
        ];
        let record = record(
            "deploy app",
            true,
            Some(UserFeedback::Explicit {
                rating: Some(5),
                correction: Some("ama logları da topla".to_owned()),
            }),
        );
        let evaluation = evaluator.evaluate(&record, &history);
        assert_eq!(evaluation.kind_success_count, 3);
        assert!(evaluation.signals.contains(&Signal::UserCorrection));
        assert!(
            matches!(evaluation.verdict, ReusableVerdict::NotYet { .. }),
            "yüksek rating düzeltme sinyalini geçersiz kılamaz"
        );
    }

    #[test]
    fn vaka_7_ozel_esik_uc_basari_gerektirir() {
        let evaluator = RuleBasedEvaluator::new(3);
        assert_eq!(evaluator.min_repeat_successes(), 3);
        // 1 geçmiş + 1 anlık = 2 < 3 → henüz değil.
        let history = vec![record("index docs", true, None)];
        let iki = evaluator.evaluate(&record("index docs", true, None), &history);
        assert_eq!(iki.kind_success_count, 2);
        assert!(matches!(iki.verdict, ReusableVerdict::NotYet { .. }));

        // 2 geçmiş + 1 anlık = 3 ≥ 3 → tekrar sinyali tamam.
        let history = vec![
            record("index docs", true, None),
            record("index docs", true, None),
        ];
        let uc = evaluator.evaluate(&record("index docs", true, None), &history);
        assert_eq!(uc.kind_success_count, 3);
        assert_eq!(uc.verdict, ReusableVerdict::Reusable);
    }

    #[test]
    fn esik_sifir_bire_sikisir() {
        let evaluator = RuleBasedEvaluator::new(0);
        assert_eq!(evaluator.min_repeat_successes(), 1);
    }
}
