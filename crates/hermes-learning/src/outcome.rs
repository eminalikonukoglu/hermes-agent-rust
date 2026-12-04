//! Outcome kaydı: görev bitiminde toplanan en küçük değerlendirme girdisi.
//!
//! docs/08-skills-learning.md §6'nın sadeleştirilmiş Phase 2–3 iskeletidir:
//! `OutcomeRecord` alanlarının tamamı agent'ın zaten ürettiği verilerden
//! kurulur; ayrıca bir telemetri altyapısı gerektirmez (§21.2 "kullanılmayan
//! hiçbir metrik toplanmaz" ilkesi).

use hermes_core::ToolCall;

/// Tek bir tamamlanmış görevin outcome kaydı.
#[derive(Debug, Clone, PartialEq)]
pub struct OutcomeRecord {
    /// Görev metni/kimliği (kullanıcının istek cümlesi veya task kimliği).
    pub task: String,
    /// Transkript özeti (ör. içerik hash'i); taslak `draft_id` türetiminde kullanılır.
    pub transcript_digest: String,
    /// Görev sırasında verilen tool çağrıları (sıra korunur).
    pub tool_calls: Vec<ToolCall>,
    /// Görev başarıyla tamamlandı mı?
    pub success: bool,
    /// Varsa kullanıcı geri bildirimi.
    pub user_feedback: Option<UserFeedback>,
}

/// Kullanıcı geri bildirimi: açık (kanallı) veya örtük (transkript sinyali).
///
/// docs/08 §6 paritesi: düzeltme sinyali skoru düşürür ama **asla tek başına
/// karar verdirmez**; kanıt olarak bir üst aşamaya taşınır.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UserFeedback {
    /// Açık geri bildirim (rating/ yorum kanalı varsa).
    Explicit {
        /// 1..=5 tarzı puan; verilmediyse `None`.
        rating: Option<u8>,
        /// Kullanıcının yazdığı düzeltme metni.
        correction: Option<String>,
    },
    /// Örtük sinyal: transkriptte düzeltme tespit edildi mi?
    Implicit {
        /// Düzeltme sinyali bulunduysa `true`.
        correction_detected: bool,
    },
}

impl UserFeedback {
    /// Düzeltme sinyali taşıyor mu? (deterministik: metin yoksa sadece bayrak)
    #[must_use]
    pub fn indicates_correction(&self) -> bool {
        match self {
            Self::Explicit { correction, .. } => correction
                .as_deref()
                .is_some_and(|text| !text.trim().is_empty()),
            Self::Implicit {
                correction_detected,
            } => *correction_detected,
        }
    }
}

impl OutcomeRecord {
    /// Deterministik görev tipi anahtarı: görev metninin ilk sözcüğü.
    ///
    /// ASCII harf/rakam/altçizgi korunur, küçük harfe indirilir; diğer
    /// karakterler sınırlayıcı sayılır (`-`), baştaki/sondaki sınırlayıcılar
    /// atılır. Boş metin `"unknown"` döner. Kural tabanlı evaluator
    /// ([`crate::evaluator::RuleBasedEvaluator`]) bu anahtarla "aynı görev
    /// tipi" karşılaştırması yapar; LLM'e dayalı sınıflandırma Phase 3'te
    /// üstüne eklenir.
    #[must_use]
    pub fn task_kind(&self) -> String {
        let mut kind = String::new();
        for ch in self.task.trim().chars() {
            if ch.is_whitespace() {
                break;
            }
            if ch.is_ascii_alphanumeric() || ch == '_' {
                kind.push(ch.to_ascii_lowercase());
            } else {
                kind.push('-');
            }
        }
        let trimmed = kind.trim_matches('-');
        if trimmed.is_empty() {
            "unknown".to_owned()
        } else {
            trimmed.to_owned()
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use hermes_core::ToolCall;

    fn record(task: &str, success: bool, feedback: Option<UserFeedback>) -> OutcomeRecord {
        OutcomeRecord {
            task: task.to_owned(),
            transcript_digest: "digest".to_owned(),
            tool_calls: vec![ToolCall::new("c1", "read_file", "{}")],
            success,
            user_feedback: feedback,
        }
    }

    #[test]
    fn task_kind_ilk_sozcukten_turetilir() {
        assert_eq!(
            record("Deploy the service", true, None).task_kind(),
            "deploy"
        );
        assert_eq!(record("PDF: fatura böl", true, None).task_kind(), "pdf");
        assert_eq!(
            record("extract_data() çağır", true, None).task_kind(),
            "extract_data"
        );
        assert_eq!(
            record("   Extract 3 rows", true, None).task_kind(),
            "extract"
        );
        assert_eq!(record("", true, None).task_kind(), "unknown");
        assert_eq!(record("   --- ?!", true, None).task_kind(), "unknown");
    }

    #[test]
    fn user_feedback_duzeltme_sinyali() {
        assert!(
            !UserFeedback::Implicit {
                correction_detected: false
            }
            .indicates_correction()
        );
        assert!(
            UserFeedback::Implicit {
                correction_detected: true
            }
            .indicates_correction()
        );
        assert!(
            !UserFeedback::Explicit {
                rating: Some(5),
                correction: None
            }
            .indicates_correction()
        );
        assert!(
            UserFeedback::Explicit {
                rating: Some(2),
                correction: Some("bunu yapma".to_owned()),
            }
            .indicates_correction()
        );
        assert!(
            !UserFeedback::Explicit {
                rating: None,
                correction: Some("  ".to_owned())
            }
            .indicates_correction()
        );
    }
}
