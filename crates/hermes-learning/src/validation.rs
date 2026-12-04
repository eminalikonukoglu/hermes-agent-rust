//! VALIDATION aşaması: taslak dry-run kontrol listesi (docs/08 §5 aşama 5'in
//! sandbox'sız iskeleti).
//!
//! Kontrol listesi (kural tabanlı, LLM'siz; sandbox'ta test koşucusu Phase 3):
//!
//! 1. `instructions-nonempty` — SKILL.md gövdesi boş değil.
//! 2. `manifest-schema` — `hermes-skills` HARDLINE şeması geçer: isim kuralı,
//!    `description` 1..=60, sürüm dolu (0.0.0 gösterge sayılmaz).
//! 3. `test-cases-present` — taslakta en az bir test case var ve her case'in
//!    id + beklentisi dolu.

use crate::draft::SkillDraft;

/// Tek kontrol maddesinin sonucu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckResult {
    /// Kontrol adı (deterministik kimlik).
    pub name: String,
    /// Geçti mi?
    pub passed: bool,
    /// İnsan-okur açıklama (Fail gerekçesi kuyrukta gösterilir).
    pub detail: String,
}

/// Doğrulama karar biçimi (Pass/Fail ikili; `PassWithWarnings` Phase 3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// Bütün maddeler geçti.
    Pass,
    /// En az bir madde düştü; taslak staging'de kalır.
    Fail,
}

/// Dry-run raporu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidationReport {
    /// Raporlanan taslak.
    pub draft_id: String,
    /// Kontrol maddeleri (sabit sıra: instructions → schema → test cases).
    pub checks: Vec<CheckResult>,
    /// Toplam karar.
    pub verdict: Verdict,
}

impl ValidationReport {
    /// `Verdict::Pass` mi?
    #[must_use]
    pub fn is_pass(&self) -> bool {
        self.verdict == Verdict::Pass
    }

    /// Düşen maddelerin adları (sad-path kuyruk mesajı için).
    #[must_use]
    pub fn failed_check_names(&self) -> Vec<&str> {
        self.checks
            .iter()
            .filter(|check| !check.passed)
            .map(|check| check.name.as_str())
            .collect()
    }
}

/// Doğrulama aşaması (durumsuz; dry-run).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ValidationStage;

impl ValidationStage {
    /// Yeni aşama.
    #[must_use]
    pub fn new() -> Self {
        Self
    }

    /// Taslağı kontrol listesinden geçirir; hiçbir dosyaya yazmaz.
    #[must_use]
    pub fn run(&self, draft: &SkillDraft) -> ValidationReport {
        let mut checks = Vec::new();

        // 1. Instructions boş değil.
        let body_filled = !draft.body.trim().is_empty();
        checks.push(CheckResult {
            name: "instructions-nonempty".to_owned(),
            passed: body_filled,
            detail: if body_filled {
                "gövde dolu".to_owned()
            } else {
                "gövde (instructions) boş: skill talimatı yok".to_owned()
            },
        });

        // 2. Manifest şema alanları dolu (hermes-skills HARDLINE + sürüm göstergesi).
        let schema_ok = draft.manifest.validate().is_ok()
            && draft.manifest.version != semver::Version::new(0, 0, 0);
        checks.push(CheckResult {
            name: "manifest-schema".to_owned(),
            passed: schema_ok,
            detail: if schema_ok {
                "manifest HARDLINE doğrulaması geçti".to_owned()
            } else {
                "manifest şema alanları eksik/geçersiz (name/description/version)".to_owned()
            },
        });

        // 3. Test case'leri var ve her case dolu.
        let cases_ok = !draft.test_cases.is_empty()
            && draft
                .test_cases
                .iter()
                .all(|case| !case.id.trim().is_empty() && !case.expectation.trim().is_empty());
        checks.push(CheckResult {
            name: "test-cases-present".to_owned(),
            passed: cases_ok,
            detail: if cases_ok {
                format!("{} test case mevcut", draft.test_cases.len())
            } else {
                "test case yok veya boş: taslak doğrulanamayacağı için yayınlanamaz".to_owned()
            },
        });

        let verdict = if checks.iter().all(|check| check.passed) {
            Verdict::Pass
        } else {
            Verdict::Fail
        };
        ValidationReport {
            draft_id: draft.draft_id.clone(),
            checks,
            verdict,
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use crate::draft::{SkillDraft, SkillDraftGenerator, SkillTestCase, TestCaseKind};
    use crate::evaluator::{OutcomeEvaluator, RuleBasedEvaluator};
    use crate::outcome::OutcomeRecord;

    fn record() -> OutcomeRecord {
        OutcomeRecord {
            task: "extract rows".to_owned(),
            transcript_digest: "d-1".to_owned(),
            tool_calls: Vec::new(),
            success: true,
            user_feedback: None,
        }
    }

    fn draft() -> SkillDraft {
        let evaluator = RuleBasedEvaluator::default();
        let history = vec![record()];
        let evaluation = evaluator.evaluate(&record(), &history);
        SkillDraftGenerator::new()
            .generate(&evaluation, &record())
            .unwrap()
    }

    #[test]
    fn tam_taslak_pass() {
        let report = ValidationStage::new().run(&draft());
        assert_eq!(report.draft_id, draft().draft_id);
        assert_eq!(report.checks.len(), 3);
        assert!(report.is_pass());
        assert!(report.failed_check_names().is_empty());
    }

    #[test]
    fn bos_instructions_fail() {
        let mut invalid = draft();
        invalid.body.clear();
        let report = ValidationStage::new().run(&invalid);
        assert!(!report.is_pass());
        assert_eq!(report.failed_check_names(), vec!["instructions-nonempty"]);
    }

    #[test]
    fn test_case_eksigi_fail() {
        let mut invalid = draft();
        invalid.test_cases.clear();
        let report = ValidationStage::new().run(&invalid);
        assert!(!report.is_pass());
        assert!(report.failed_check_names().contains(&"test-cases-present"));

        // Boş id'li case de sayılmaz.
        let mut weak = draft();
        weak.test_cases = vec![SkillTestCase {
            id: "   ".to_owned(),
            kind: TestCaseKind::StaticCheck,
            expectation: "beklenti".to_owned(),
        }];
        let report = ValidationStage::new().run(&weak);
        assert!(!report.is_pass());
    }

    #[test]
    fn manifest_schema_ihlali_fail() {
        let mut invalid = draft();
        invalid.manifest.version = semver::Version::new(0, 0, 0);
        let report = ValidationStage::new().run(&invalid);
        assert!(!report.is_pass());
        assert!(report.failed_check_names().contains(&"manifest-schema"));
    }
}
