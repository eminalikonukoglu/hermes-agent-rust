//! SKILL LIFECYCLE yönetimi API'si (docs/08-skills-learning.md §7.3 onay
//! kapısı modları, §4.5 rollback kuralları, §9 seviye terfisi ve PLAN §8
//! "otomatik değişiklik sınırlı ve denetlenebilir" hedefi).
//!
//! **Kapsam kararı:** gerçek CLI bağlantısı (`hermes skills …` alt komutları)
//! entegratördedir; crate yalnızca politika + builder API'sini taşır. API,
//! pipeline'ın tamamını tek kapıda birleştirir:
//!
//! 1. [`SkillLifecycle::submit_draft`] — review fork → validation → onay
//!    kapısı zinciri ([`SubmissionOutcome`]); kuyruklama [`SkillLifecycle::approve`]
//!    / [`SkillLifecycle::deny`] ile sonuçlanır.
//! 2. [`SkillLifecycle::promote`] — yeni sürüm promosyonu; [`LifecyclePolicy`]
//!    koşulları (§7.3: doğrulama, diff boyutu, köken/kilit guard'ları)
//!    sağlanırsa otomatik, sağlanmazsa kullanıcıya bırakılır.
//! 3. [`SkillLifecycle::rollback`] / [`SkillLifecycle::restore`] — pointer
//!    çevrimi; **fail-closed**: hedef sürümün blob'u depoda yoksa hiçbir
//!    şey yapılmaz (kısmi geri alma yok, §4.5).
//!
//! Tüm kalıcı mutasyonlar [`LifecycleEvent`] denetim izine yazılır;
//! [`SkillLifecycle::audit_jsonl`] §7.4 ledger biçiminde dökür.

use semver::Version;
use serde::{Deserialize, Serialize};

use hermes_skills::store::VersionRecord;
use hermes_skills::{ContentStore, CurrentPointer, SkillError};

use crate::approval::InstalledSkill;
use crate::curator::SkillSnapshot;
use crate::draft::SkillDraft;
use crate::error::LearnError;
use crate::review::{HeuristicReviewer, ReviewDecision, ReviewFork, ReviewInput};
use crate::validation::{ValidationStage, Verdict};

/// Registry işlemleri sözleşmesi: lifecycle'ın sürüm depositine erişimi.
///
/// [`ContentStore`] bu trait'i gerçekler; testler/entegratör sahte registry
/// verebilir. "Rollback fail-closed" kontrolü bu trait'in sözleşmesidir.
pub trait LifecycleRegistry {
    /// Taslağı sürüm depositine yazar (blob + kayıt + pointer).
    ///
    /// # Errors
    /// Depo hatası [`SkillError`].
    fn install_draft(&mut self, draft: &SkillDraft) -> Result<InstalledSkill, SkillError>;

    /// Yama önerisi üretir ([`crate::improve::ImprovementLoop::propose_patch`]).
    ///
    /// # Errors
    /// Depo hatası [`LearnError`].
    fn propose_patch(
        &self,
        skill: &str,
        note: impl Into<String>,
    ) -> Result<Option<crate::improve::PatchProposal>, LearnError>;

    /// Yama önerisini uygular.
    ///
    /// # Errors
    /// Depo hatası [`LearnError`].
    fn apply_patch(
        &mut self,
        proposal: &crate::improve::PatchProposal,
    ) -> Result<VersionRecord, LearnError>;

    /// **Fail-closed rollback:** hedef sürümün kaydı ve blob'u varsa pointer
    /// çevrilir; blob eksikse hata döner ve pointer **değişmez**.
    ///
    /// # Errors
    /// Sürüm kayıtlı değilse veya blob'u eksikse [`SkillError::NotFound`];
    /// pointer çevrilmeden önce blob varlığı doğrulanır (kısmi geri alma yok).
    fn rollback_checked(&mut self, skill: &str, to: &Version) -> Result<(), SkillError>;

    /// Aktif pointer.
    ///
    /// # Errors
    /// Depo hatası [`SkillError`].
    fn current(&self, skill: &str) -> Result<Option<CurrentPointer>, SkillError>;

    /// Sürüm kayıtları.
    ///
    /// # Errors
    /// Depo hatası [`SkillError`].
    fn versions(&self, skill: &str) -> Result<Vec<VersionRecord>, SkillError>;
}

impl LifecycleRegistry for ContentStore {
    fn install_draft(&mut self, draft: &SkillDraft) -> Result<InstalledSkill, SkillError> {
        crate::approval::SkillRegistryWrite::install(self, draft)
    }

    fn propose_patch(
        &self,
        skill: &str,
        note: impl Into<String>,
    ) -> Result<Option<crate::improve::PatchProposal>, LearnError> {
        crate::improve::ImprovementLoop::new().propose_patch(self, skill, note)
    }

    fn apply_patch(
        &mut self,
        proposal: &crate::improve::PatchProposal,
    ) -> Result<VersionRecord, LearnError> {
        crate::improve::ImprovementLoop::new().apply_patch(self, proposal)
    }

    fn rollback_checked(&mut self, skill: &str, to: &Version) -> Result<(), SkillError> {
        // 1. Sürüm kaydı dolu olmalı (her kayıt blob hash'i taşır).
        let records = self.versions(skill)?;
        let Some(record) = records.iter().find(|existing| existing.version == *to) else {
            return Err(SkillError::NotFound {
                detail: format!("skill {skill}: sürüm {to} kayıtlı değil"),
            });
        };
        // 2. Blob varlığı — pointer çevrilmeden ÖNCE. Eksikse hiçbir yazma
        //    yapılmaz: fail-closed (docs/08 §4.5 "kısmi geri alma yok").
        self.get(&record.hash)?;
        // 3. Pointer çevrimi (ContentStore kayıt varlığını yeniden doğrular).
        self.rollback(skill, to)
    }

    fn current(&self, skill: &str) -> Result<Option<CurrentPointer>, SkillError> {
        self.current(skill)
    }

    fn versions(&self, skill: &str) -> Result<Vec<VersionRecord>, SkillError> {
        self.versions(skill)
    }
}

/// Onay kapısı modu (docs/08 §7.3 üçlüsünün crate karşılığı).
///
/// `Inline` etkileşimli sorma bir UI işidir; crate düzeyinde `Queue` ile aynı
/// sonucu üretir (kuyruğa girer, kullanıcı kararı beklenir).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApprovalMode {
    /// Politika koşulları sağlanırsa kullanıcıya sormadan yaz.
    Auto,
    /// Her değişim kuyruğa; açık onay ([`SkillLifecycle::approve`]) bekler.
    Queue,
}

impl Default for ApprovalMode {
    /// Varsayılan politika güvenli tutulur (PLAN §14): kuyruk.
    fn default() -> Self {
        Self::Queue
    }
}

/// Onay/terfi politikası (docs/08 §7.3 politika koşulları + §7.1 matris).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LifecyclePolicy {
    /// Onay kapısı modu.
    pub approval_mode: ApprovalMode,
    /// `user_created` skill'lere agent patch'i izni (§7.1 opt-in).
    pub allow_agent_patches_user: bool,
    /// Otomatik promosyon için izinli maksimum satır-farkı; aşımı **reddi
    /// değil** kullanıcıya devir sebebidir (değişim sınırlı tutulur).
    pub max_auto_diff_lines: usize,
    /// Her promosyon öncesi doğrulama şartı (§7.2 zinciri).
    pub require_validation_pass: bool,
}

impl Default for LifecyclePolicy {
    /// Parite: kuyruk modu, opt-in kapalı, diff eşiği 80 satır, doğrulama şart.
    fn default() -> Self {
        Self {
            approval_mode: ApprovalMode::default(),
            allow_agent_patches_user: false,
            max_auto_diff_lines: 80,
            require_validation_pass: true,
        }
    }
}

/// Lifecycle denetim eylemleri (docs/08 §7.4 ledger alan karşılıkları).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum LifecycleAction {
    /// Taslak onay kuyruğuna girdi.
    DraftQueued,
    /// Taslak review fork tarafından veto edildi; staging'de kaldı.
    DraftReviewVetoed,
    /// Taslak doğrulamadan geçemedi; staging'de kaldı.
    DraftValidationFailed,
    /// Taslak reddedildi (§5: ret → `denied` denetim kaydı).
    DraftDenied,
    /// Taslak onaylandı ve sürüm deposuna yazıldı.
    DraftApproved,
    /// Yeni sürüm otomatik politikayla promosyon edildi.
    Promoted,
    /// Pointer bir önceki/kayıtlı sürüme çevrildi.
    RolledBack,
    /// Arşivdeki/önceki sürüm yeniden aktif edildi (restore).
    Restored,
}

/// Tek denetim izi girdisi (JSONL ledger satırına dökülebilir).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LifecycleEvent {
    /// Mutasyon sırası (deterministik sayaç; gerçek zaman entegratördedir).
    pub seq: u64,
    /// Eylem.
    pub action: LifecycleAction,
    /// Skill adı.
    pub skill: String,
    /// Önceki sürüm (varsa).
    pub from_version: Option<String>,
    /// Sonraki sürüm (varsa).
    pub to_version: Option<String>,
    /// İnsan-okur gerekçe.
    pub reason: String,
}

/// Taslak sunumunun sonuç hali (pipeline'ın tek kapıdan geçişi).
#[derive(Debug, Clone, PartialEq)]
pub enum SubmissionOutcome {
    /// Review fork veto etti; kuyruğa girmedi, staging'de kaldı.
    ReviewVetoed {
        /// Veto gerekçeleri.
        reasons: Vec<String>,
    },
    /// Doğrulama geçemedi; kuyruğa girmedi (§5 sad-path: gerekçe raporlanır).
    ValidationFailed {
        /// Düşen kontrol adları.
        failed_checks: Vec<String>,
    },
    /// Otomatik politikayla kuruldu.
    Installed(InstalledSkill),
    /// Onay kuyruğuna girdi; [`SkillLifecycle::approve`] bekler.
    Queued,
}

/// Promosyon karar hali.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PromotionOutcome {
    /// Politika koşulları sağlandı; yeni sürüm yazıldı ve pointer çevrildi.
    Applied(VersionRecord),
    /// Koşullar auto-eşiği aştı (diff boyutu/pinned): kullanıcı kararı.
    RequiresUser {
        /// Kararı bekleten gerekçe.
        reason: String,
    },
    /// Yazma yolu tamamen kapalı (köken/kilit/doğrulama/yokluk).
    Denied {
        /// Red gerekçesi.
        reason: String,
    },
}

/// Skill yaşam döngüsü yöneticisi (builder ile kurulur).
#[derive(Debug, Clone)]
pub struct SkillLifecycle<R> {
    registry: R,
    policy: LifecyclePolicy,
    forks: ReviewFork,
    pending: Vec<SkillDraft>,
    audit: Vec<LifecycleEvent>,
    seq: u64,
}

/// [`SkillLifecycle`] kurucu zinciri (builder üslubu).
#[derive(Debug, Clone)]
pub struct LifecycleBuilder<R> {
    registry: R,
    policy: LifecyclePolicy,
}

impl<R> LifecycleBuilder<R> {
    /// Politikayı değiştirir.
    #[must_use]
    pub fn policy(mut self, policy: LifecyclePolicy) -> Self {
        self.policy = policy;
        self
    }

    /// Yöneticiyi kurar.
    #[must_use]
    pub fn build(self) -> SkillLifecycle<R> {
        SkillLifecycle {
            registry: self.registry,
            policy: self.policy,
            forks: ReviewFork::new(),
            pending: Vec::new(),
            audit: Vec::new(),
            seq: 0,
        }
    }
}

impl<R: LifecycleRegistry> SkillLifecycle<R> {
    /// Builder girişi.
    #[must_use]
    pub fn builder(registry: R) -> LifecycleBuilder<R> {
        LifecycleBuilder {
            registry,
            policy: LifecyclePolicy::default(),
        }
    }

    /// Etkin politika.
    #[must_use]
    pub fn policy(&self) -> &LifecyclePolicy {
        &self.policy
    }

    /// Registry erişimi (okuma; test/entegratör introspeksiyonu için).
    #[must_use]
    pub fn registry(&self) -> &R {
        &self.registry
    }

    /// Değiştirilebilir registry erişimi.
    pub fn registry_mut(&mut self) -> &mut R {
        &mut self.registry
    }

    /// Onay bekleyen taslaklar (sıra: sunum sırası).
    #[must_use]
    pub fn pending(&self) -> &[SkillDraft] {
        &self.pending
    }

    /// Denetim izi (sıra: mutasyon sırası).
    #[must_use]
    pub fn audit(&self) -> &[LifecycleEvent] {
        &self.audit
    }

    /// Denetim izini §7.4 ledger biçiminde JSONL metnine dökür (kalıcı
    /// `.ledger.jsonl` yazımı entegratördedir).
    #[must_use]
    pub fn audit_jsonl(&self) -> String {
        let mut out = String::new();
        for event in &self.audit {
            if let Ok(line) = serde_json::to_string(event) {
                out.push_str(&line);
                out.push('\n');
            }
        }
        out
    }

    /// Taslağı pipeline'ın tamamından geçirir.
    ///
    /// Sıra (docs/08 §5): review fork (deterministik temizleyici) →
    /// validation → onay kapısı. Veto/doğrulama hatası kuyruğa **girmez**
    /// (sessiz veri kaybı yok: sonuç gerekçesiyle döner).
    ///
    /// # Errors
    /// Review fork durum makinesi hataları ([`LearnError::Review`]).
    pub fn submit_draft(&mut self, draft: SkillDraft) -> Result<SubmissionOutcome, LearnError> {
        let input = ReviewInput::for_draft(draft.clone());
        let record = self.forks.run(&input, &HeuristicReviewer)?;
        if record.decision == ReviewDecision::Veto {
            self.log(
                LifecycleAction::DraftReviewVetoed,
                draft.manifest.name.as_ref(),
                None,
                None,
                &record.reasons.join("; "),
            );
            return Ok(SubmissionOutcome::ReviewVetoed {
                reasons: record.reasons,
            });
        }

        let report = ValidationStage::new().run(&draft);
        if report.verdict != Verdict::Pass {
            let failed = report
                .failed_check_names()
                .iter()
                .map(ToString::to_string)
                .collect();
            self.log(
                LifecycleAction::DraftValidationFailed,
                draft.manifest.name.as_ref(),
                None,
                None,
                "doğrulama düşüşü",
            );
            return Ok(SubmissionOutcome::ValidationFailed {
                failed_checks: failed,
            });
        }

        match self.policy.approval_mode {
            ApprovalMode::Auto => match self.registry.install_draft(&draft) {
                Ok(installed) => {
                    self.log(
                        LifecycleAction::DraftApproved,
                        draft.manifest.name.as_ref(),
                        None,
                        Some(&installed.version.to_string()),
                        "otomatik politika (auto approve)",
                    );
                    Ok(SubmissionOutcome::Installed(installed))
                }
                Err(err) => {
                    // Fail-closed: yazma başarısız → taslak kuyruğa düşer,
                    // sessiz kayıp yok (docs/08 §7.3 auto mod davranışı).
                    self.pending.push(draft.clone());
                    self.log(
                        LifecycleAction::DraftQueued,
                        draft.manifest.name.as_ref(),
                        None,
                        None,
                        &format!("otomatik yazma başarısız, kuyruğa düştü: {err}"),
                    );
                    Ok(SubmissionOutcome::Queued)
                }
            },
            ApprovalMode::Queue => {
                self.pending.push(draft.clone());
                self.log(
                    LifecycleAction::DraftQueued,
                    draft.manifest.name.as_ref(),
                    None,
                    None,
                    "onay bekleniyor",
                );
                Ok(SubmissionOutcome::Queued)
            }
        }
    }

    /// Kuyruktaki taslağı onaylar ve registry'ye yazar.
    ///
    /// # Errors
    /// Registry yazımı başarısız olursa taslak kuyrukta kalır (fail-closed)
    /// ve hata döner. Kuyrukta `draft_id` yoksa `Ok(None)`.
    pub fn approve(&mut self, draft_id: &str) -> Result<Option<InstalledSkill>, LearnError> {
        let Some(index) = self
            .pending
            .iter()
            .position(|draft| draft.draft_id == draft_id)
        else {
            return Ok(None);
        };
        let draft = self.pending.remove(index);
        match self.registry.install_draft(&draft) {
            Ok(installed) => {
                self.log(
                    LifecycleAction::DraftApproved,
                    draft.manifest.name.as_ref(),
                    None,
                    Some(&installed.version.to_string()),
                    "kullanıcı onayı",
                );
                Ok(Some(installed))
            }
            Err(err) => {
                // Fail-closed: taslağı kaybetme, yerine geri koy.
                self.pending.insert(index, draft);
                Err(err.into())
            }
        }
    }

    /// Kuyruktaki taslağı gerekçeyle reddeder; kuyruktan çıkar ve denetim
    /// izine `DraftDenied` yazar. Kuyrukta yoksa `false` döner.
    pub fn deny(&mut self, draft_id: &str, reason: impl Into<String>) -> bool {
        let Some(index) = self
            .pending
            .iter()
            .position(|draft| draft.draft_id == draft_id)
        else {
            return false;
        };
        let draft = self.pending.remove(index);
        self.log(
            LifecycleAction::DraftDenied,
            draft.manifest.name.as_ref(),
            None,
            None,
            &reason.into(),
        );
        true
    }

    /// Yeni sürüm promosyonu: politika değerlendirmesi → yama uygulaması.
    ///
    /// Politika zinciri (§7.3): köken/kilit guard'ı → doğrulama şartı →
    /// diff boyutu. İlk engel karar türünü belirler; **RequiresUser/Denied
    /// durumunda depoya hiçbir yazma yapılmaz**.
    ///
    /// # Errors
    /// Registry hataları — yalnızca `Applied` yolunda yazma yapılır; öneri
    /// üretimi hatası politika geçildikten sonra gelir.
    pub fn promote(
        &mut self,
        skill: &str,
        note: impl Into<String>,
        base_skill_md: &str,
        new_skill_md: String,
        target: &SkillSnapshot,
        validation_passed: bool,
    ) -> Result<PromotionOutcome, LearnError> {
        let note = note.into();

        // 1. Köken/kilit guard'ı (§7.1): locked asla; bundled/hub asla;
        //    user yalnız opt-in.
        if target.locked {
            return Ok(PromotionOutcome::Denied {
                reason: format!("skill {skill} kilitli; her yazma yolu reddedilir"),
            });
        }
        if !target
            .origin
            .curator_writable(self.policy.allow_agent_patches_user)
        {
            return Ok(PromotionOutcome::Denied {
                reason: format!(
                    "köken {} otomatik promosyona kapalı (§7.1 matrisi)",
                    target.origin.as_str()
                ),
            });
        }

        // 2. Doğrulama şartı.
        if self.policy.require_validation_pass && !validation_passed {
            return Ok(PromotionOutcome::Denied {
                reason: "doğrulama raporu geçmedi; publish yok (§7.2)".to_owned(),
            });
        }

        // 3. Diff boyutu / pinned: aşım kullanıcı kararıdır (değişim sınırlı).
        let diff_lines = changed_line_count(base_skill_md, &new_skill_md);
        let from_version = self.registry.current(skill)?.map(|p| p.version.to_string());
        if target.pinned {
            return Ok(PromotionOutcome::RequiresUser {
                reason: "skill pinned: otomatik geçiş muafiyeti; kullanıcı kararı gerekli"
                    .to_owned(),
            });
        }
        if diff_lines > self.policy.max_auto_diff_lines {
            return Ok(PromotionOutcome::RequiresUser {
                reason: format!(
                    "satır farkı {diff_lines} > eşik {}; kullanıcı kararı gerekli",
                    self.policy.max_auto_diff_lines
                ),
            });
        }

        // 4. Uygula: taban sürümü registry'den çöz, çağıranın içeriğiyle yaz.
        let Some(proposal) = self.registry.propose_patch(skill, note)? else {
            return Ok(PromotionOutcome::Denied {
                reason: format!("skill {skill} registry'de yok; promosyon değil kurulum gerekir"),
            });
        };
        let applied = crate::improve::PatchProposal {
            skill: proposal.skill,
            base_version: proposal.base_version,
            new_version: proposal.new_version,
            new_skill_md,
            note: proposal.note,
        };
        let record = self.registry.apply_patch(&applied)?;
        self.log(
            LifecycleAction::Promoted,
            skill,
            from_version.as_deref(),
            Some(&record.version.to_string()),
            &format!("otomatik politika: doğrulama geçti, satır farkı {diff_lines} ≤ eşik"),
        );
        Ok(PromotionOutcome::Applied(record))
    }

    /// Kayıtlı bir sürüme geri döner (**fail-closed**: blob eksikse pointer
    /// değişmez, kısmi geri alma yok).
    ///
    /// # Errors
    /// Sürüm/blob bulunamıyorsa [`LearnError::Registry`] — pointer güncellenmez.
    pub fn rollback(&mut self, skill: &str, to: &Version) -> Result<(), LearnError> {
        let from = self.registry.current(skill)?.map(|p| p.version.to_string());
        self.registry.rollback_checked(skill, to)?;
        self.log(
            LifecycleAction::RolledBack,
            skill,
            from.as_deref(),
            Some(&to.to_string()),
            "fail-closed rollback: hedef sürüm blob'u doğrulandı",
        );
        Ok(())
    }

    /// Arşivden/önceki sürümden geri yükleme: `rollback` ile aynı mekanik,
    /// farklı denetim eylemi (docs/08 §4.5 "silme yok; restore edilebilir").
    ///
    /// # Errors
    /// [`SkillLifecycle::rollback`] ile aynı.
    pub fn restore(&mut self, skill: &str, to: &Version) -> Result<(), LearnError> {
        let from = self.registry.current(skill)?.map(|p| p.version.to_string());
        self.registry.rollback_checked(skill, to)?;
        self.log(
            LifecycleAction::Restored,
            skill,
            from.as_deref(),
            Some(&to.to_string()),
            "restore: pointer kayıtlı sürüme çevrildi",
        );
        Ok(())
    }

    /// Denetim izine yazar.
    fn log(
        &mut self,
        action: LifecycleAction,
        skill: &str,
        from_version: Option<&str>,
        to_version: Option<&str>,
        reason: &str,
    ) {
        self.seq += 1;
        self.audit.push(LifecycleEvent {
            seq: self.seq,
            action,
            skill: skill.to_owned(),
            from_version: from_version.map(str::to_owned),
            to_version: to_version.map(str::to_owned),
            reason: reason.to_owned(),
        });
    }
}

/// Satır hizalı yaklaşık fark sayısı: ortak önek/son ek dışındaki satırlar.
///
/// Promosyon eşiği için yeterli deterministik yaklaşım; gerçek diff üretimi
/// bu crate'in kapsamı değildir.
#[must_use]
pub fn changed_line_count(base: &str, new: &str) -> usize {
    let base_lines: Vec<&str> = base.lines().collect();
    let new_lines: Vec<&str> = new.lines().collect();
    let mut common_prefix = 0;
    while common_prefix < base_lines.len()
        && common_prefix < new_lines.len()
        && base_lines[common_prefix] == new_lines[common_prefix]
    {
        common_prefix += 1;
    }
    let mut common_suffix = 0;
    while common_suffix < base_lines.len() - common_prefix
        && common_suffix < new_lines.len() - common_prefix
        && base_lines[base_lines.len() - 1 - common_suffix]
            == new_lines[new_lines.len() - 1 - common_suffix]
    {
        common_suffix += 1;
    }
    (base_lines.len() - common_prefix - common_suffix)
        + (new_lines.len() - common_prefix - common_suffix)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use crate::curator::{LifecycleState, SkillOrigin};
    use crate::draft::SkillDraftGenerator;
    use crate::evaluator::{OutcomeEvaluator, RuleBasedEvaluator};
    use crate::outcome::OutcomeRecord;
    use hermes_skills::SkillName;
    use tempfile::TempDir;

    fn record() -> OutcomeRecord {
        OutcomeRecord {
            task: "extract invoice totals".to_owned(),
            transcript_digest: "digest-lifecycle".to_owned(),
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

    fn lifecycle() -> (TempDir, SkillLifecycle<ContentStore>) {
        let dir = TempDir::new().unwrap();
        let store = ContentStore::open(dir.path()).unwrap();
        let lifecycle = SkillLifecycle::builder(store).build();
        (dir, lifecycle)
    }

    /// Otomatik onay modlu lifecycle: submit_draft doğrudan registry'ye yazar.
    fn auto_lifecycle() -> (TempDir, SkillLifecycle<ContentStore>) {
        let dir = TempDir::new().unwrap();
        let store = ContentStore::open(dir.path()).unwrap();
        let lifecycle = SkillLifecycle::builder(store)
            .policy(LifecyclePolicy {
                approval_mode: ApprovalMode::Auto,
                ..LifecyclePolicy::default()
            })
            .build();
        (dir, lifecycle)
    }

    /// Hedef snapshot üretici.
    fn target(skill: &str) -> SkillSnapshot {
        SkillSnapshot {
            name: SkillName::new(skill).unwrap(),
            origin: SkillOrigin::AgentCreated,
            pinned: false,
            locked: false,
            cron_referenced: false,
            state: LifecycleState::Active,
            deprecated: false,
            tags: Vec::new(),
            category: None,
            idle_days: 0,
        }
    }

    #[test]
    fn submit_draft_otomatik_modda_kurulur() {
        let dir = TempDir::new().unwrap();
        let store = ContentStore::open(dir.path()).unwrap();
        let mut lifecycle = SkillLifecycle::builder(store)
            .policy(LifecyclePolicy {
                approval_mode: ApprovalMode::Auto,
                ..LifecyclePolicy::default()
            })
            .build();
        match lifecycle.submit_draft(draft()).unwrap() {
            SubmissionOutcome::Installed(installed) => {
                assert_eq!(installed.version.to_string(), "0.1.0");
            }
            other => panic!("beklenmeyen sonuç: {other:?}"),
        }
        assert!(
            lifecycle
                .audit()
                .iter()
                .any(|event| event.action == LifecycleAction::DraftApproved)
        );
        drop(lifecycle);
        drop(dir);
    }

    #[test]
    fn submit_draft_kuyruk_modunda_bekler_ve_onaylanir() {
        let (dir, mut lifecycle) = lifecycle();
        let draft = draft();
        let draft_id = draft.draft_id.clone();
        match lifecycle.submit_draft(draft.clone()).unwrap() {
            SubmissionOutcome::Queued => {}
            other => panic!("beklenmeyen sonuç: {other:?}"),
        }
        assert_eq!(lifecycle.pending().len(), 1);
        assert!(
            lifecycle
                .audit()
                .iter()
                .any(|event| event.action == LifecycleAction::DraftQueued)
        );

        let installed = lifecycle.approve(&draft_id).unwrap().unwrap();
        assert_eq!(installed.name.as_str(), "extract");
        assert!(lifecycle.pending().is_empty());
        // Bilinmeyen id: None.
        assert!(lifecycle.approve("yok").unwrap().is_none());
        drop(lifecycle);
        drop(dir);
    }

    #[test]
    fn submit_draft_veto_kuyruga_girmez() {
        let (dir, mut lifecycle) = lifecycle();
        let mut bad = draft();
        bad.manifest.name = SkillName::new("pr-777").unwrap();
        match lifecycle.submit_draft(bad).unwrap() {
            SubmissionOutcome::ReviewVetoed { reasons } => {
                assert!(reasons.iter().any(|reason| reason.contains("oturum/PR")));
            }
            other => panic!("beklenmeyen sonuç: {other:?}"),
        }
        // Veto denetim izine yazıldı ama kuyruk ve registry boş.
        assert!(
            lifecycle
                .audit()
                .iter()
                .any(|event| event.action == LifecycleAction::DraftReviewVetoed)
        );
        assert!(lifecycle.pending().is_empty());
        assert!(lifecycle.registry.versions("pr-777").unwrap().is_empty());
        drop(lifecycle);
        drop(dir);
    }

    #[test]
    fn submit_draft_bos_govde_once_review_vetosu_alir() {
        // docs/08 §5 pipeline sırası: REVIEW FORK, VALIDATION'dan ÖNCE gelir;
        // boş gövde ilk kapıda veto edilir. Aynı ihlal validation'da da
        // düşer — savunma derinliği (farklı reviewer gerçeklemelerine karşı).
        let (dir, mut lifecycle) = lifecycle();
        let mut bad = draft();
        bad.body.clear();
        match lifecycle.submit_draft(bad).unwrap() {
            SubmissionOutcome::ReviewVetoed { reasons } => {
                assert!(
                    reasons.iter().any(|reason| reason.contains("gövde")),
                    "{reasons:?}"
                );
            }
            other => panic!("beklenmeyen sonuç: {other:?}"),
        }
        assert!(lifecycle.pending().is_empty());
        // Savunma derinliği: review'dan kaçan aynı taslak validation'da düşer.
        let mut bypass = draft();
        bypass.body.clear();
        let report = crate::validation::ValidationStage::new().run(&bypass);
        assert!(
            report
                .failed_check_names()
                .contains(&"instructions-nonempty")
        );
        drop(lifecycle);
        drop(dir);
    }

    #[test]
    fn ret_denetimi_yazar() {
        let (dir, mut lifecycle) = lifecycle();
        let draft = draft();
        let draft_id = draft.draft_id.clone();
        lifecycle.submit_draft(draft).unwrap();
        assert!(lifecycle.deny(&draft_id, "kapsam dışı"));
        assert!(lifecycle.pending().is_empty());
        let denied = lifecycle
            .audit()
            .iter()
            .find(|event| event.action == LifecycleAction::DraftDenied)
            .unwrap_or_else(|| panic!("DraftDenied kaydı yok"));
        assert_eq!(denied.reason, "kapsam dışı");
        // Bilinmeyen id: ret yok.
        assert!(!lifecycle.deny("yok", "gerekçe"));
        drop(lifecycle);
        drop(dir);
    }

    #[test]
    fn promote_oto_kosulda_yamar() {
        let (dir, mut lifecycle) = auto_lifecycle();
        // Önce v0.1.0 kur.
        lifecycle.submit_draft(draft()).unwrap();
        let base_hash = lifecycle
            .registry()
            .current("extract")
            .unwrap()
            .unwrap()
            .hash;
        let base_md = String::from_utf8(lifecycle.registry().get(&base_hash).unwrap()).unwrap();

        let new_md = format!("{base_md}\n## Pitfalls\n\n- not\n");
        match lifecycle
            .promote(
                "extract",
                "pitfall notu",
                &base_md,
                new_md,
                &target("extract"),
                true,
            )
            .unwrap()
        {
            PromotionOutcome::Applied(record) => {
                assert_eq!(record.version.to_string(), "0.1.1");
            }
            other => panic!("beklenmeyen sonuç: {other:?}"),
        }
        // Audit: Promoted satırı from/to taşır.
        let promoted = lifecycle
            .audit()
            .iter()
            .find(|event| event.action == LifecycleAction::Promoted)
            .unwrap_or_else(|| panic!("Promoted kaydı yok"));
        assert_eq!(promoted.from_version.as_deref(), Some("0.1.0"));
        assert_eq!(promoted.to_version.as_deref(), Some("0.1.1"));
        drop(lifecycle);
        drop(dir);
    }

    #[test]
    fn promote_locked_ve_yabanci_koken_reddeder() {
        let (dir, mut lifecycle) = lifecycle();
        let mut locked = target("demo");
        locked.locked = true;
        let outcome = lifecycle
            .promote("demo", "not", "", "yeni".to_owned(), &locked, true)
            .unwrap();
        assert!(matches!(outcome, PromotionOutcome::Denied { .. }));

        let mut bundled = target("demo");
        bundled.origin = SkillOrigin::Bundled;
        let outcome = lifecycle
            .promote("demo", "not", "", "yeni".to_owned(), &bundled, true)
            .unwrap();
        assert!(matches!(outcome, PromotionOutcome::Denied { .. }));

        let mut user = target("demo");
        user.origin = SkillOrigin::UserCreated;
        let outcome = lifecycle
            .promote("demo", "not", "", "yeni".to_owned(), &user, true)
            .unwrap();
        assert!(
            matches!(outcome, PromotionOutcome::Denied { .. }),
            "opt-in kapalıyken user red"
        );
        drop(lifecycle);
        drop(dir);
    }

    #[test]
    fn promote_dogrulama_gecmeyince_red() {
        let (dir, mut lifecycle) = lifecycle();
        let outcome = lifecycle
            .promote(
                "extract",
                "not",
                "",
                "yeni".to_owned(),
                &target("extract"),
                false,
            )
            .unwrap();
        match outcome {
            PromotionOutcome::Denied { reason } => {
                assert!(reason.contains("doğrulama"), "{reason}");
            }
            other => panic!("beklenmeyen sonuç: {other:?}"),
        }
        drop(lifecycle);
        drop(dir);
    }

    #[test]
    fn promote_buyuk_diff_ve_pinned_kullaniciya_devreder() {
        let (dir, mut lifecycle) = lifecycle();
        let big = "satır\n".repeat(200);
        let outcome = lifecycle
            .promote("demo", "not", "", big, &target("demo"), true)
            .unwrap();
        assert!(matches!(outcome, PromotionOutcome::RequiresUser { .. }));

        let mut pinned = target("demo");
        pinned.pinned = true;
        let outcome = lifecycle
            .promote("demo", "not", "", "küçük değişik".to_owned(), &pinned, true)
            .unwrap();
        assert!(matches!(outcome, PromotionOutcome::RequiresUser { .. }));
        drop(lifecycle);
        drop(dir);
    }

    #[test]
    fn rollback_fail_closed_blob_eksiginde_pointer_degismez() {
        let (dir, mut lifecycle) = auto_lifecycle();
        lifecycle.submit_draft(draft()).unwrap();
        // v0.1.0 → yama ile v0.1.1.
        let base_hash = lifecycle
            .registry()
            .current("extract")
            .unwrap()
            .unwrap()
            .hash;
        let base_md = String::from_utf8(lifecycle.registry().get(&base_hash).unwrap()).unwrap();
        let new_md = format!("{base_md}\n## Pitfalls\n\n- ikinci not\n");
        let outcome = lifecycle
            .promote(
                "extract",
                "ikinci not",
                &base_md,
                new_md,
                &target("extract"),
                true,
            )
            .unwrap();
        assert!(matches!(outcome, PromotionOutcome::Applied(_)));

        // v0.1.1'in blob'unu fiziksel sil (bozuk depo senaryosu).
        let v011_hash = lifecycle
            .registry()
            .current("extract")
            .unwrap()
            .unwrap()
            .hash;
        let blob_path = lifecycle
            .registry()
            .root()
            .join("blobs")
            .join("sha256")
            .join(&v011_hash);
        std::fs::remove_file(&blob_path).unwrap();

        // Kayıtlı ama blob'u sağlam v0.1.0'a rollback: başarılı.
        lifecycle
            .rollback("extract", &Version::new(0, 1, 0))
            .unwrap();
        assert_eq!(
            lifecycle
                .registry()
                .current("extract")
                .unwrap()
                .unwrap()
                .version
                .to_string(),
            "0.1.0"
        );

        // Blob'u eksik v0.1.1'e "ileri" gitmek istemek → fail-closed.
        let err = lifecycle
            .rollback("extract", &Version::new(0, 1, 1))
            .err()
            .unwrap_or_else(|| panic!("NotFound bekleniyordu"));
        assert!(
            matches!(err, LearnError::Registry(SkillError::NotFound { .. })),
            "{err}"
        );
        // Pointer hâlâ 0.1.0: kısmi geri alma/alma YOK.
        assert_eq!(
            lifecycle
                .registry()
                .current("extract")
                .unwrap()
                .unwrap()
                .version
                .to_string(),
            "0.1.0"
        );
        drop(lifecycle);
        drop(dir);
    }

    #[test]
    fn restore_arsiv_senaryosunda_pointer_cevirir() {
        let (dir, mut lifecycle) = auto_lifecycle();
        lifecycle.submit_draft(draft()).unwrap();
        let base_hash = lifecycle
            .registry()
            .current("extract")
            .unwrap()
            .unwrap()
            .hash;
        let base_md = String::from_utf8(lifecycle.registry().get(&base_hash).unwrap()).unwrap();
        lifecycle
            .promote(
                "extract",
                "not",
                &base_md,
                format!("{base_md}\n## Pitfalls\n\n- not\n"),
                &target("extract"),
                true,
            )
            .unwrap();
        assert!(matches!(
            lifecycle.audit().last().map(|event| &event.action),
            Some(LifecycleAction::Promoted)
        ));

        // "Arşiv" sonrası restore: pointer v0.1.0'a, sonra yeniden v0.1.1'e.
        lifecycle
            .restore("extract", &Version::new(0, 1, 0))
            .unwrap();
        lifecycle
            .restore("extract", &Version::new(0, 1, 1))
            .unwrap();
        let restored = lifecycle
            .audit()
            .iter()
            .filter(|event| event.action == LifecycleAction::Restored)
            .count();
        assert_eq!(restored, 2);
        drop(lifecycle);
        drop(dir);
    }

    #[test]
    fn audit_jsonl_serilestirilir() {
        let (dir, mut lifecycle) = auto_lifecycle();
        lifecycle.submit_draft(draft()).unwrap();
        let jsonl = lifecycle.audit_jsonl();
        assert!(jsonl.contains("\"action\":\"DraftApproved\""), "{jsonl}");
        assert!(jsonl.contains("\"skill\":\"extract\""), "{jsonl}");
        drop(lifecycle);
        drop(dir);
    }

    #[test]
    fn satir_farki_olcumu() {
        assert_eq!(changed_line_count("", ""), 0);
        assert_eq!(changed_line_count("a\nb\nc", "a\nb\nc"), 0);
        assert_eq!(changed_line_count("a\nb", "a\nb\nc\nd"), 2);
        assert_eq!(changed_line_count("a\nx\nc", "a\ny\nc"), 2);
        assert_eq!(changed_line_count("", "tek"), 1);
    }
}
