//! REVIEW FORK sözleşmesi (docs/08-skills-learning.md §5 aşama 4'ün fork
//! katmanı: "skill draft için izole review agent sözleşmesi").
//!
//! **Fork nedir?** docs/08 §5 tablosundaki "fork" sahipliği: ana konuşmadan
//! kopmuş arka plan değerlendirme görevi. Sözleşmenin taşıdığı invariantlar:
//!
//! 1. **İzolasyon:** fork, draft'ın ve kanıtın **kopyasını** ([`ReviewInput`])
//!    alır; paylaşılan duruma referansı yoktur — yarım yazma yapamaz.
//! 2. **Konuşmayı bloklamaz:** koşum arka plandadır; bu crate'teki karşılığı,
//!    fork kaydının tamamının ana akıştan bağımsız tutulmasıdır (gerçek async
//!    task sarmalayıcı entegratördedir; bkz. modül doc'unun "entegrasyon" notu).
//! 3. **Aynı anda tek fork:** çalışan fork varken yeni tetik **düşürülür**
//!    ([`ReviewError::AlreadyRunning`]) — base-hermes review fork paritesi.
//! 4. **Veto/passes kaydı:** her sonuçlandırılan fork bir [`ReviewRecord`]
//!    üretir; veto edilen taslağın onay kapısına ulaşması sözleşme dışıdır.
//!
//! Fork iptali (kullanıcı turn'i devraldığında) yarım kayıt bırakmaz:
//! [`ReviewFork::cancel`]Running kaydını kapatır, [`ReviewRecord`] **yazmaz**.

use std::collections::BTreeMap;

use crate::draft::SkillDraft;

/// Fork'un izole girdisi: draft + kanıt anlık görüntüsü.
///
/// Bilinçli olarak **sahiplikli** (owned) tipler taşır: fork, ana oturumun
/// durumuna referans tutamaz; transcript özeti gibi alanlar zaten kopyadır.
#[derive(Debug, Clone, PartialEq)]
pub struct ReviewInput {
    /// Değerlendirilecek taslak (fork'a ait kopya).
    pub draft: SkillDraft,
    /// Fork'un incelemesine dayanak kanıt notları (düzeltme alıntıları,
    /// hata özetleri — docs/08 §5 stage 4 sinyalleri).
    pub evidence: Vec<String>,
}

impl ReviewInput {
    /// Taslak odaklı girdi kurar; kanıt boş başlar.
    #[must_use]
    pub fn for_draft(draft: SkillDraft) -> Self {
        Self {
            draft,
            evidence: Vec::new(),
        }
    }

    /// Kanıt notu ekler (builder üslubu).
    #[must_use]
    pub fn with_evidence(mut self, note: impl Into<String>) -> Self {
        self.evidence.push(note.into());
        self
    }
}

/// Review agent sözleşmesi: izole girdiden karar.
///
/// Gerçekleme LLM'li fork (entegratör) veya deterministik temizleyici
/// ([`HeuristicReviewer`]) olabilir. Karar **saf** olmalıdır: girdi dışına
/// yazma yapamaz, girdiyi değiştiremez.
pub trait ReviewAgent {
    /// Girdiyi değerlendirir.
    fn review(&self, input: &ReviewInput) -> ReviewVerdict;
}

/// Review kararı: geçer ya da veto.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReviewDecision {
    /// Taslak onay kapısına gönderilebilir.
    Pass,
    /// Taslak staging'de kalır; gerekçe kullanıcıya sunulur (sessiz veri
    /// kaybı yok — docs/08 §5 sad-path ilkesi).
    Veto,
}

/// Tek fork'un değerlendirme çıktısı.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReviewVerdict {
    /// Karar.
    pub decision: ReviewDecision,
    /// Karar gerekçeleri (insan-okur; veto'da zorunlu olan ilk gerekçe).
    pub reasons: Vec<String>,
}

impl ReviewVerdict {
    /// Geçiş kararı; gerekçeler raporda gösterilir.
    #[must_use]
    pub fn pass(reasons: Vec<String>) -> Self {
        Self {
            decision: ReviewDecision::Pass,
            reasons,
        }
    }

    /// Veto kararı; en az bir gerekçe zorunludur (boş gerekçeli veto
    /// [`ReviewVerdict::veto`]'da `kayıt-edilemedi` gerekçesine çevrilir).
    #[must_use]
    pub fn veto(reasons: Vec<String>) -> Self {
        let reasons = if reasons.is_empty() {
            vec!["gerekçe belirtilmedi".to_owned()]
        } else {
            reasons
        };
        Self {
            decision: ReviewDecision::Veto,
            reasons,
        }
    }

    /// Geçer mi?
    #[must_use]
    pub fn is_pass(&self) -> bool {
        self.decision == ReviewDecision::Pass
    }
}

/// Sonuçlanan fork'un veto/passes kaydı (denetim izi satırı).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReviewRecord {
    /// Fork kimliği (`fork-<sıra>`; deterministik).
    pub fork_id: String,
    /// İncelenen taslak.
    pub draft_id: String,
    /// Karar.
    pub decision: ReviewDecision,
    /// Gerekçeler.
    pub reasons: Vec<String>,
}

/// Fork durum makinesi kaydı.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ForkStatus {
    /// `spawn` ile açıldı; sonuç bekleniyor.
    Running,
    /// Değerlendirme tamamlandı; veto/passes kaydı yazıldı.
    Completed(ReviewDecision),
    /// Kullanıcı turn'i devraldı; yarım kayıt yok.
    Cancelled,
}

/// Tek fork'un registry satırı.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ForkRecord {
    /// Fork kimliği.
    pub fork_id: String,
    /// İncelenen taslak kimliği.
    pub draft_id: String,
    /// Durum.
    pub status: ForkStatus,
}

/// Fork yaşam döngüsü hataları.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ReviewError {
    /// Çalışan fork varken yeni tetik düşürülür (aynı anda tek fork).
    #[error("çalışan review fork'u var: {current}; yeni tetik düşürüldü (parity: tek fork)")]
    AlreadyRunning {
        /// Devam eden fork'un kimliği.
        current: String,
    },
    /// Bilinmeyen fork kimliği.
    #[error("bilinmeyen review fork'u: {0}")]
    UnknownFork(String),
    /// Fork Running durumunda değilken sonuçlanması istendi.
    #[error("fork {0} Running değil; sonuç kaydedilemez")]
    NotRunning(String),
}

/// Review fork yöneticisi: durum makinesi + veto/passes kaydı.
///
/// Koşum modeli: `spawn` → (entegratör arka planda agent'ı koşturur) →
/// `finish`/`cancel`. [`ReviewFork::run`] bu üç adımı senkron birleştirir
/// (deterministik test ve kural tabanlı review için pratik yol).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ReviewFork {
    /// `fork-<sıra>` üretimi için sıradaki numara.
    next_seq: u64,
    /// Açık fork (tek fork invariant'ı).
    running: Option<String>,
    /// Fork kayıtları (kimliğe göre).
    forks: BTreeMap<String, ForkRecord>,
    /// Sonuçlanan fork'ların veto/passes kaydı (sıra: sonuçlanma sırası).
    audit: Vec<ReviewRecord>,
}

impl ReviewFork {
    /// Yeni yönetici.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Aynı anda tek fork kuralıyla fork açar.
    ///
    /// # Errors
    /// Çalışan fork varsa [`ReviewError::AlreadyRunning`] — çağıran tetiği
    /// düşürür (base-hermes davranışı: yeni tetik, çalışan review varken
    /// kuyruğa alınmaz, atılır).
    pub fn spawn(&mut self, input: &ReviewInput) -> Result<String, ReviewError> {
        if let Some(current) = &self.running {
            return Err(ReviewError::AlreadyRunning {
                current: current.clone(),
            });
        }
        let fork_id = format!("fork-{}", self.next_seq);
        self.next_seq += 1;
        self.running = Some(fork_id.clone());
        self.forks.insert(
            fork_id.clone(),
            ForkRecord {
                fork_id: fork_id.clone(),
                draft_id: input.draft.draft_id.clone(),
                status: ForkStatus::Running,
            },
        );
        Ok(fork_id)
    }

    /// Fork'u karar ile kapatır ve veto/passes kaydını yazar.
    ///
    /// # Errors
    /// Fork bilinmiyorsa [`ReviewError::UnknownFork`]; Running değilse
    /// [`ReviewError::NotRunning`] (çift sonuçlama/iptal sonrası).
    pub fn finish(
        &mut self,
        fork_id: &str,
        verdict: ReviewVerdict,
    ) -> Result<ReviewRecord, ReviewError> {
        let record = self.close(fork_id, ForkStatus::Completed(verdict.decision.clone()))?;
        let full = ReviewRecord {
            fork_id: record.fork_id,
            draft_id: record.draft_id,
            decision: verdict.decision,
            reasons: verdict.reasons,
        };
        self.audit.push(full.clone());
        Ok(full)
    }

    /// Kullanıcı turn'i devraldığında fork'u iptal eder: Running kapanır,
    /// **veto/passes kaydı yazılmaz** (yarım kayıt yok).
    ///
    /// # Errors
    /// Fork bilinmiyorsa [`ReviewError::UnknownFork`]; Running değilse
    /// [`ReviewError::NotRunning`].
    pub fn cancel(&mut self, fork_id: &str) -> Result<ForkRecord, ReviewError> {
        self.close(fork_id, ForkStatus::Cancelled)
    }

    /// Kaydı duruma kapatır ve tek-fork kilidini boşaltır.
    fn close(&mut self, fork_id: &str, status: ForkStatus) -> Result<ForkRecord, ReviewError> {
        if self.running.as_deref() != Some(fork_id) {
            // Açık kilidi olan fork bile kayıtlı olmak zorunda; yoksa bilinmez.
            return Err(match self.forks.get(fork_id) {
                Some(_) => ReviewError::NotRunning(fork_id.to_owned()),
                None => ReviewError::UnknownFork(fork_id.to_owned()),
            });
        }
        let record = self
            .forks
            .get_mut(fork_id)
            .ok_or_else(|| ReviewError::UnknownFork(fork_id.to_owned()))?;
        record.status = status;
        self.running = None;
        Ok(record.clone())
    }

    /// Şu anda Running fork var mı?
    #[must_use]
    pub fn is_running(&self) -> bool {
        self.running.is_some()
    }

    /// Fork kaydı.
    #[must_use]
    pub fn record(&self, fork_id: &str) -> Option<&ForkRecord> {
        self.forks.get(fork_id)
    }

    /// Veto/passes kaydı (sıra: sonuçlanma sırası).
    #[must_use]
    pub fn audit(&self) -> &[ReviewRecord] {
        &self.audit
    }

    /// Toplam sayılar: (fork sayısı, geçen, veto).
    #[must_use]
    pub fn stats(&self) -> (usize, usize, usize) {
        let passes = self
            .audit
            .iter()
            .filter(|record| record.decision == ReviewDecision::Pass)
            .count();
        let vetoes = self.audit.len() - passes;
        (self.forks.len(), passes, vetoes)
    }

    /// Spawn + agent koşumu + finish üç adımını senkron birleştirir.
    ///
    /// # Errors
    /// [`ReviewError::AlreadyRunning`] (yeni tetik düşürüldü) veya fork
    /// durum makinesi hataları.
    pub fn run(
        &mut self,
        input: &ReviewInput,
        agent: &dyn ReviewAgent,
    ) -> Result<ReviewRecord, ReviewError> {
        let fork_id = self.spawn(input)?;
        let verdict = agent.review(input);
        self.finish(&fork_id, verdict)
    }
}

/// Deterministik temizleyici review agent (LLM'siz; docs/08 §5 "PR
/// numarası/oturum artefaktı adı = ret" kuralı + test edilebilirlik şartı).
///
/// Kurallar (hepsi kural tabanlı, veto gerekçeli):
///
/// 1. Manifest HARDLINE doğrulaması geçmez → veto.
/// 2. Adı PR/issue/oturum artefaktı biçiminde (`pr-123`, `1234`, `tsk-01h…`)
///    → veto.
/// 3. Gövde (instructions) boş → veto.
/// 4. Test case yok → veto (§19.7 "test edilebilir" sözü).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct HeuristicReviewer;

impl HeuristicReviewer {
    /// Yeni temizleyici.
    #[must_use]
    pub fn new() -> Self {
        Self
    }
}

impl ReviewAgent for HeuristicReviewer {
    fn review(&self, input: &ReviewInput) -> ReviewVerdict {
        let draft = &input.draft;

        if let Err(err) = draft.manifest.validate() {
            return ReviewVerdict::veto(vec![format!("manifest doğrulaması: {err}")]);
        }
        if let Some(reason) = artifact_name_veto(draft.manifest.name.as_str()) {
            return ReviewVerdict::veto(vec![reason]);
        }
        if draft.body.trim().is_empty() {
            return ReviewVerdict::veto(vec!["gövde (instructions) boş".to_owned()]);
        }
        if draft.test_cases.is_empty() {
            return ReviewVerdict::veto(vec![
                "test case yok: doğrulanabilir skill şartı (§19.7) sağlanmadı".to_owned(),
            ]);
        }

        ReviewVerdict::pass(vec![format!(
            "manifest geçerli, {} test case mevcut",
            draft.test_cases.len()
        )])
    }
}

/// Oturum/PR artefaktı adı tespiti: `pr-…`, `issue-…`, `tsk…`, `ses…`
/// ön ekli saf-numaralı adlar ve salt-numaralı adlar ret kuralına takılır
/// (docs/08 §5: "PR numarası/oturum artefaktı adı = ret").
#[must_use]
fn artifact_name_veto(name: &str) -> Option<String> {
    let veto = || {
        Some(format!(
            "taslak adı '{name}' oturum/PR artefaktı biçiminde; sınıf-adı kuralı gereği ret"
        ))
    };
    let digits_only = !name.is_empty() && name.bytes().all(|byte| byte.is_ascii_digit());
    if digits_only {
        return veto();
    }
    for prefix in ["pr-", "issue-", "tsk-", "ses-"] {
        if let Some(rest) = name.strip_prefix(prefix)
            && !rest.is_empty()
            && rest.bytes().all(|byte| byte.is_ascii_digit())
        {
            return veto();
        }
    }
    None
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use crate::draft::SkillDraftGenerator;
    use crate::evaluator::{OutcomeEvaluator, RuleBasedEvaluator};
    use crate::outcome::OutcomeRecord;

    fn draft() -> SkillDraft {
        let record = OutcomeRecord {
            task: "extract invoice totals".to_owned(),
            transcript_digest: "digest-review".to_owned(),
            tool_calls: Vec::new(),
            success: true,
            user_feedback: None,
        };
        let evaluator = RuleBasedEvaluator::default();
        let history = vec![record.clone()];
        let evaluation = evaluator.evaluate(&record, &history);
        SkillDraftGenerator::new()
            .generate(&evaluation, &record)
            .unwrap()
    }

    #[test]
    fn fork_spawn_finish_ve_veto_kaydi() {
        let mut forks = ReviewFork::new();
        let input = ReviewInput::for_draft(draft());
        let fork_id = forks.spawn(&input).unwrap();
        assert!(forks.is_running());

        let record = forks
            .finish(&fork_id, ReviewVerdict::pass(vec!["temiz".to_owned()]))
            .unwrap();
        assert_eq!(record.decision, ReviewDecision::Pass);
        assert_eq!(record.draft_id, input.draft.draft_id);
        assert!(!forks.is_running());

        let (total, passes, vetoes) = forks.stats();
        assert_eq!((total, passes, vetoes), (1, 1, 0));
        assert_eq!(forks.audit().len(), 1);
    }

    #[test]
    fn tek_fork_kurali_ikinci_tetik_dusurulur() {
        let mut forks = ReviewFork::new();
        forks.spawn(&ReviewInput::for_draft(draft())).unwrap();

        let err = forks
            .spawn(&ReviewInput::for_draft(draft()))
            .err()
            .unwrap_or_else(|| panic!("AlreadyRunning bekleniyordu"));
        let ReviewError::AlreadyRunning { current } = &err else {
            panic!("yanlış hata: {err}")
        };
        assert!(current.starts_with("fork-"), "{current}");
        // İkinci spawn kayıt açmamış olmalı: tek fork invariant'ı.
        assert_eq!(forks.stats().0, 1);
    }

    #[test]
    fn finish_sonrasi_spawn_yeniden_acilir() {
        let mut forks = ReviewFork::new();
        let first = forks
            .spawn(&ReviewInput::for_draft(draft()))
            .map_err(|err| err.to_string())
            .unwrap();
        forks
            .finish(&first, ReviewVerdict::pass(Vec::new()))
            .unwrap();
        let second = forks
            .spawn(&ReviewInput::for_draft(draft()))
            .map_err(|err| err.to_string())
            .unwrap();
        assert_ne!(first, second);
    }

    #[test]
    fn cancel_yarim_kayit_birakmaz() {
        let mut forks = ReviewFork::new();
        let fork_id = forks.spawn(&ReviewInput::for_draft(draft())).unwrap();
        let record = forks.cancel(&fork_id).unwrap();
        assert_eq!(record.status, ForkStatus::Cancelled);
        assert!(!forks.is_running());
        assert!(forks.audit().is_empty(), "iptal veto/passes yazmamalı");

        // İptal sonrası finish NotRunning; spawn yeniden çalışır.
        let err = forks
            .finish(&fork_id, ReviewVerdict::pass(Vec::new()))
            .err()
            .unwrap_or_else(|| panic!("NotRunning bekleniyordu"));
        assert!(matches!(err, ReviewError::NotRunning(_)), "{err}");
        assert!(forks.spawn(&ReviewInput::for_draft(draft())).is_ok());
    }

    #[test]
    fn veto_gerekcesi_boşsa_doldurulur() {
        let verdict = ReviewVerdict::veto(Vec::new());
        assert!(!verdict.is_pass());
        assert_eq!(verdict.reasons, vec!["gerekçe belirtilmedi".to_owned()]);
    }

    #[test]
    fn bilinmeyen_fork_hatalari() {
        let mut forks = ReviewFork::new();
        let err = forks
            .finish("fork-99", ReviewVerdict::pass(Vec::new()))
            .err()
            .unwrap_or_else(|| panic!("UnknownFork bekleniyordu"));
        assert!(matches!(err, ReviewError::UnknownFork(_)), "{err}");
        let err = forks
            .cancel("fork-99")
            .err()
            .unwrap_or_else(|| panic!("UnknownFork bekleniyordu"));
        assert!(matches!(err, ReviewError::UnknownFork(_)), "{err}");
    }

    #[test]
    fn temizleyici_iyi_taslagi_gecer() {
        let input = ReviewInput::for_draft(draft()).with_evidence("iki kez başarılı");
        let verdict = HeuristicReviewer::new().review(&input);
        assert!(verdict.is_pass(), "{verdict:?}");
        assert!(
            verdict
                .reasons
                .iter()
                .any(|reason| reason.contains("2 test case")),
            "{verdict:?}"
        );
    }

    #[test]
    fn temizleyici_pr_adi_veto_ler() {
        let mut bad = draft();
        bad.manifest.name = hermes_skills::SkillName::new("pr-1234").unwrap();
        let verdict = HeuristicReviewer::new().review(&ReviewInput::for_draft(bad));
        assert!(!verdict.is_pass());
        assert!(
            verdict
                .reasons
                .iter()
                .any(|reason| reason.contains("oturum/PR artefaktı")),
            "{verdict:?}"
        );

        // Salt-numaralı ad da ret.
        let mut numeric = draft();
        numeric.manifest.name = hermes_skills::SkillName::new("4242").unwrap();
        assert!(
            !HeuristicReviewer::new()
                .review(&ReviewInput::for_draft(numeric))
                .is_pass()
        );

        // `pr-armut` gibi numarasız ön ek ret değil.
        let mut named = draft();
        named.manifest.name = hermes_skills::SkillName::new("pr-armut").unwrap();
        assert!(
            HeuristicReviewer::new()
                .review(&ReviewInput::for_draft(named))
                .is_pass()
        );
    }

    #[test]
    fn temizleyici_testcase_ve_govde_eksigi_veto_eder() {
        let mut empty_body = draft();
        empty_body.body.clear();
        let verdict = HeuristicReviewer::new().review(&ReviewInput::for_draft(empty_body));
        assert!(
            verdict
                .reasons
                .iter()
                .any(|reason| reason.contains("gövde")),
            "{verdict:?}"
        );

        let mut no_tests = draft();
        no_tests.test_cases.clear();
        let verdict = HeuristicReviewer::new().review(&ReviewInput::for_draft(no_tests));
        assert!(!verdict.is_pass(), "{verdict:?}");
    }

    #[test]
    fn run_uçtan_uca_kayit_yazar() {
        let mut forks = ReviewFork::new();
        let record = forks
            .run(&ReviewInput::for_draft(draft()), &HeuristicReviewer)
            .unwrap();
        assert_eq!(record.decision, ReviewDecision::Pass);
        assert_eq!(forks.audit().len(), 1);
        assert!(!forks.is_running());
    }
}
