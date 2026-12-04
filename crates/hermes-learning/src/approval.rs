//! USER/POLICY APPROVAL aşaması ve SKILL REGISTRY yazımı (docs/08 §5 aşama
//! 6–7, §7.3 onay kapısı).
//!
//! **Değişmez:** [`ApprovalPolicy::RequireApproval`] (varsayılan) modunda
//! onaysız taslak registry'ye **girmez** — pending queue'da bekler. Onay
//! geldiğinde taslak [`SkillRegistryWrite`] arabirimi üzerinden
//! `hermes-skills` sürüm deposuna (blob + sürüm kaydı + aktif pointer)
//! yazılır. Tüm kararlar [`ApprovalEvent`] denetim izinde birikir.

use hermes_skills::store::ContentStore;
use hermes_skills::{SkillError, SkillName};

use crate::draft::SkillDraft;
use crate::error::LearnError;
use semver::Version;

/// Onay politikası.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApprovalPolicy {
    /// Her taslak kuyruğa düşer; açık onay olmadan registry'ye yazılmaz
    /// (PLAN.md §14 "varsayılan politika güvenli tutulur").
    RequireApproval,
    /// Politika koşulları sağlanmış kabul edilir: submit anında yazılır.
    /// Yazım hatası durumunda taslak güvenli tarafa (kuyruk) düşer.
    AutoApprove,
}

impl Default for ApprovalPolicy {
    /// Varsayılan: onay zorunlu.
    fn default() -> Self {
        Self::RequireApproval
    }
}

/// Kuyrukta bekleyen taslak.
#[derive(Debug, Clone, PartialEq)]
pub struct PendingDraft {
    /// Onayı bekleyen taslak.
    pub draft: SkillDraft,
}

/// Registry'ye yazılmış skill'in künyesi.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstalledSkill {
    /// Kurulan skill adı.
    pub name: SkillName,
    /// Kurulan sürüm.
    pub version: Version,
    /// SKILL.md blob sha256 özeti (hex).
    pub hash: String,
}

/// SKILL REGISTRY yazma arabirimi: onaylı taslağı sürüm depositine taşır.
///
/// `hermes-skills::ContentStore` doğal uygulamadır (bağımlılık serbest:
/// merge'li sözleşme); testler kendi sahte yazarlarını verebilir.
pub trait SkillRegistryWrite {
    /// Taslağı registry'ye yazar: blob put + sürüm kaydı + pointer çevrimi.
    ///
    /// # Errors
    /// Depo IO/şema hataları [`SkillError`] olarak döner; yazım atomiktir
    /// (kısmi kurulum bırakmaz).
    fn install(&mut self, draft: &SkillDraft) -> Result<InstalledSkill, SkillError>;
}

impl SkillRegistryWrite for ContentStore {
    fn install(&mut self, draft: &SkillDraft) -> Result<InstalledSkill, SkillError> {
        // Savunma katmanı: gate'e gelmeyen kural dışı taslak yazılamaz.
        draft.manifest.validate()?;
        let skill_md = draft.to_skill_md();
        let hash = self.put(skill_md.as_bytes())?;
        let name = draft.manifest.name.as_str();
        let version = draft.manifest.version.clone();
        self.record_version(name, version.clone(), &hash)?;
        // Aktif görünüm: pointer yeni sürüme çevrilir (eski sürüm kayıtlı kalır).
        self.rollback(name, &version)?;
        Ok(InstalledSkill {
            name: draft.manifest.name.clone(),
            version,
            hash,
        })
    }
}

/// Kuyruk kararının türü.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GateSubmission {
    /// `AutoApprove`: submit anında registry'ye yazıldı.
    Installed(InstalledSkill),
    /// `RequireApproval`: kuyruğa alındı; registry'ye yazılmadı.
    Queued,
}

/// Denetim izi eylemi.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApprovalAction {
    /// Taslak kuyruğa alındı / değerlendirildi.
    Submitted,
    /// Kullanıcı/politika onayladı.
    Approved,
    /// `AutoApprove` modunda otomatik onay.
    AutoApproved,
    /// Red: gerekçe taşır.
    Denied {
        /// Ret gerekçesi.
        reason: String,
    },
}

/// Tek denetim izi kaydı.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApprovalEvent {
    /// Taslak kimliği.
    pub draft_id: String,
    /// Skill adı.
    pub skill: String,
    /// Eylem.
    pub action: ApprovalAction,
}

/// Onay kapısı: policy + pending queue + denetim izi + registry yazıcısı.
#[derive(Debug)]
pub struct ApprovalGate<S> {
    policy: ApprovalPolicy,
    sink: S,
    queue: Vec<PendingDraft>,
    audit: Vec<ApprovalEvent>,
}

impl<S: SkillRegistryWrite> ApprovalGate<S> {
    /// Kapıyı politikayla kurar.
    #[must_use]
    pub fn new(policy: ApprovalPolicy, sink: S) -> Self {
        Self {
            policy,
            sink,
            queue: Vec::new(),
            audit: Vec::new(),
        }
    }

    /// Etkin politika.
    #[must_use]
    pub fn policy(&self) -> ApprovalPolicy {
        self.policy
    }

    /// Bekleyen taslaklar (sıralı: submit sırası).
    #[must_use]
    pub fn pending(&self) -> &[PendingDraft] {
        &self.queue
    }

    /// Denetim izi.
    #[must_use]
    pub fn audit(&self) -> &[ApprovalEvent] {
        &self.audit
    }

    /// Taslağı kapıya sunar.
    ///
    /// - [`ApprovalPolicy::RequireApproval`]: kuyruğa girer, **registry'ye
    ///   yazılmaz**, [`GateSubmission::Queued`] döner.
    /// - [`ApprovalPolicy::AutoApprove`]: doğrudan yazılır; yazım başarısızsa
    ///   taslak kuyruğa düşer (fail-closed: sessiz kayıp yok).
    pub fn submit(&mut self, draft: SkillDraft) -> GateSubmission {
        self.audit.push(ApprovalEvent {
            draft_id: draft.draft_id.clone(),
            skill: draft.manifest.name.to_string(),
            action: ApprovalAction::Submitted,
        });
        match self.policy {
            ApprovalPolicy::RequireApproval => {
                self.queue.push(PendingDraft { draft });
                GateSubmission::Queued
            }
            ApprovalPolicy::AutoApprove => match self.sink.install(&draft) {
                Ok(installed) => {
                    self.audit.push(ApprovalEvent {
                        draft_id: draft.draft_id,
                        skill: installed.name.to_string(),
                        action: ApprovalAction::AutoApproved,
                    });
                    GateSubmission::Installed(installed)
                }
                Err(_) => {
                    self.queue.push(PendingDraft { draft });
                    GateSubmission::Queued
                }
            },
        }
    }

    /// Kuyruktaki taslağı onaylar ve registry'ye yazar.
    ///
    /// # Errors
    /// Registry yazımı başarısız olursa taslak kuyrukta kalır ve hata döner.
    /// Kuyrukta `draft_id` yoksa `Ok(None)` döner.
    pub fn approve(&mut self, draft_id: &str) -> Result<Option<InstalledSkill>, LearnError> {
        let Some(index) = self
            .queue
            .iter()
            .position(|pending| pending.draft.draft_id == draft_id)
        else {
            return Ok(None);
        };
        let draft = self.queue.remove(index).draft;
        match self.sink.install(&draft) {
            Ok(installed) => {
                self.audit.push(ApprovalEvent {
                    draft_id: draft.draft_id.clone(),
                    skill: draft.manifest.name.to_string(),
                    action: ApprovalAction::Approved,
                });
                Ok(Some(installed))
            }
            Err(err) => {
                // Fail-closed: taslağı kaybetme, yerine geri koy.
                self.queue.insert(index, PendingDraft { draft });
                Err(err.into())
            }
        }
    }

    /// Kuyruktaki taslağı gerekçeyle reddeder; kuyruktan çıkar ve denetim izine
    /// `Denied` yazar. Kuyrukta yoksa `false` döner.
    pub fn deny(&mut self, draft_id: &str, reason: impl Into<String>) -> bool {
        let Some(index) = self
            .queue
            .iter()
            .position(|pending| pending.draft.draft_id == draft_id)
        else {
            return false;
        };
        let draft = self.queue.remove(index).draft;
        self.audit.push(ApprovalEvent {
            draft_id: draft.draft_id,
            skill: draft.manifest.name.to_string(),
            action: ApprovalAction::Denied {
                reason: reason.into(),
            },
        });
        true
    }

    /// Yazarı geri verir (kuyruk bitince depoya erişim için).
    pub fn into_sink(self) -> S {
        self.sink
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use crate::draft::SkillDraftGenerator;
    use crate::evaluator::{OutcomeEvaluator, RuleBasedEvaluator};
    use crate::outcome::OutcomeRecord;
    use tempfile::TempDir;

    fn record() -> OutcomeRecord {
        OutcomeRecord {
            task: "index docs".to_owned(),
            transcript_digest: "digest-approve".to_owned(),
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

    fn store() -> (TempDir, ContentStore) {
        let dir = TempDir::new().unwrap();
        let store = ContentStore::open(dir.path()).unwrap();
        (dir, store)
    }

    #[test]
    fn require_approval_onaysiz_registry_girmez() {
        let (dir, store) = store();
        let mut gate = ApprovalGate::new(ApprovalPolicy::RequireApproval, store);
        assert_eq!(gate.policy(), ApprovalPolicy::RequireApproval);

        let draft = draft();
        match gate.submit(draft) {
            GateSubmission::Queued => {}
            GateSubmission::Installed(_) => panic!("onaysız kurulum olmamalı"),
        }
        assert_eq!(gate.pending().len(), 1);

        // Kuyrukta beklese bile sürüm deposu boş kalmalı: onaysız yazma YOK.
        let store = gate.into_sink();
        let versions = store
            .versions("index")
            .map_err(|err| err.to_string())
            .unwrap();
        assert!(
            versions.is_empty(),
            "onaysız taslak sürüm deposuna girmemeli"
        );
        drop(store);
        drop(dir);
    }

    #[test]
    fn onay_registry_ye_yazar_ve_pointer_cevirir() {
        let (dir, store) = store();
        let mut gate = ApprovalGate::new(ApprovalPolicy::RequireApproval, store);
        let draft = draft();
        let draft_id = draft.draft_id.clone();
        let skill_md = draft.to_skill_md();
        gate.submit(draft);

        let installed = gate.approve(&draft_id).unwrap().unwrap();
        assert_eq!(installed.name.as_str(), "index");
        assert_eq!(installed.version.to_string(), "0.1.0");
        assert!(gate.pending().is_empty());

        // Denetim izi: Submitted + Approved.
        let actions: Vec<&ApprovalAction> = gate.audit().iter().map(|e| &e.action).collect();
        assert!(
            actions
                .iter()
                .any(|action| matches!(action, ApprovalAction::Submitted))
        );
        assert!(
            actions
                .iter()
                .any(|action| matches!(action, ApprovalAction::Approved))
        );

        let sink = gate.into_sink();
        let content = String::from_utf8(sink.get(&installed.hash).unwrap()).unwrap();
        assert_eq!(content, skill_md, "blob taslağın SKILL.md'si olmalı");
        let pointer = sink.current("index").unwrap().unwrap();
        assert_eq!(pointer.version.to_string(), "0.1.0");
        assert_eq!(sink.versions("index").unwrap().len(), 1);
        drop(dir);
    }

    #[test]
    fn ret_denetimi_kaydeder() {
        let (dir, store) = store();
        let mut gate = ApprovalGate::new(ApprovalPolicy::RequireApproval, store);
        let draft = draft();
        let draft_id = draft.draft_id.clone();
        gate.submit(draft);

        assert!(gate.deny(&draft_id, "kapsam dışı desen"));
        assert!(gate.pending().is_empty());

        let denied = gate
            .audit()
            .iter()
            .find(|event| matches!(event.action, ApprovalAction::Denied { .. }))
            .unwrap_or_else(|| panic!("Denied kaydı yok"));
        match &denied.action {
            ApprovalAction::Denied { reason } => assert_eq!(reason, "kapsam dışı desen"),
            _ => panic!("yanlış eylem"),
        }
        assert_eq!(denied.draft_id, draft_id);

        // Bilinmeyen id: ret yok.
        assert!(!gate.deny("yok", "gerekçe"));
        drop(dir);
    }

    #[test]
    fn auto_approve_dogrudan_yazar() {
        let (dir, store) = store();
        let mut gate = ApprovalGate::new(ApprovalPolicy::AutoApprove, store);
        match gate.submit(draft()) {
            GateSubmission::Installed(installed) => {
                assert_eq!(installed.name.as_str(), "index");
            }
            GateSubmission::Queued => panic!("auto modda kuyruğa düşmemeli"),
        }
        assert!(gate.pending().is_empty());
        drop(dir);
    }

    #[test]
    fn bilinmeyen_id_none_doner() {
        let (dir, store) = store();
        let mut gate = ApprovalGate::new(ApprovalPolicy::RequireApproval, store);
        gate.submit(draft());
        assert!(gate.approve("yok-olan-id").unwrap().is_none());
        assert_eq!(gate.pending().len(), 1);
        drop(dir);
    }
}
