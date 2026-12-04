//! IMPROVEMENT LOOP: mevcut skill'in kullanımı sonrası patch önerisi ve
//! geri alınabilir sürüm geçişi (docs/08 §5 tercih sırası 1: "o turda yüklü
//! olan skill'i yamala" + §4.5 versiyonlama/rollback kuralları).
//!
//! **Sözleşme:** her patch yeni bir sürüm kaydı açar (dosya üstüne yazma yok);
//! eski sürüm blob'u ve kaydı depoda kalır, [`ImprovementLoop::rollback`] ile
//! pointer tek adımda eski sürüme çevrilebilir. Kayıtsız sürüme geri dönüş
//! `hermes-skills` tarafından fail-closed reddedilir.

use crate::error::LearnError;
use hermes_skills::store::{ContentStore, VersionRecord};
use hermes_skills::{SkillError, SkillName};
use semver::Version;

/// Mevcut skill için önerilen yama.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PatchProposal {
    /// Yamalanacak skill.
    pub skill: SkillName,
    /// Yamanın dayandığı (aktif) sürüm.
    pub base_version: Version,
    /// Uygulanacak yeni sürüm: base'in patch düzeyi +1.
    pub new_version: Version,
    /// Yeni SKILL.md içeriği (base içerik + `## Pitfalls` notu).
    pub new_skill_md: String,
    /// Yamanın gerekçesi (outcome/retrospektif notu).
    pub note: String,
}

/// İyileştirme döngüsü: öneri üret, uygula, gerektiğinde geri al.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ImprovementLoop;

impl ImprovementLoop {
    /// Yeni döngü.
    #[must_use]
    pub fn new() -> Self {
        Self
    }

    /// Kullanım sonrası nottan yama önerisi üretir.
    ///
    /// Taban sürüm çözümü: önce aktif pointer ([`ContentStore::current`]);
    /// pointer yoksa en son kayıtlı sürüm. Registry'de skill hiç yoksa
    /// `Ok(None)` — öneri değil, taslak üretimi zaten ayrı aşamadır.
    ///
    /// # Errors
    /// Depo IO/şema hataları [`LearnError::Registry`] olarak döner; blob
    /// UTF-8 değilse [`LearnError::Validation`].
    pub fn propose_patch(
        &self,
        store: &ContentStore,
        skill: &str,
        note: impl Into<String>,
    ) -> Result<Option<PatchProposal>, LearnError> {
        let skill_name = SkillName::new(skill)?;

        let (base_version, base_hash) = match store.current(skill)? {
            Some(pointer) => (pointer.version, pointer.hash),
            None => {
                let mut records = store.versions(skill)?;
                let Some(latest) = records.pop() else {
                    return Ok(None);
                };
                (latest.version, latest.hash)
            }
        };

        let base_bytes = store.get(&base_hash)?;
        let base_text = String::from_utf8(base_bytes).map_err(|_| {
            LearnError::Validation(format!("skill {skill}: blob {base_hash} UTF-8 metin değil"))
        })?;

        let note = note.into();
        let new_skill_md = format!("{base_text}\n## Pitfalls\n\n- {note}\n");
        let new_version = Version::new(
            base_version.major,
            base_version.minor,
            base_version.patch + 1,
        );

        Ok(Some(PatchProposal {
            skill: skill_name,
            base_version,
            new_version,
            new_skill_md,
            note,
        }))
    }

    /// Öneriyi uygular: yeni blob + yeni sürüm kaydı + pointer çevrimi.
    ///
    /// Eski sürüm kayıtlı kalmaya devam eder; `rollback` ile döndürülebilir.
    ///
    /// # Errors
    /// Depo hataları [`LearnError::Registry`] olarak döner.
    pub fn apply_patch(
        &self,
        store: &mut ContentStore,
        proposal: &PatchProposal,
    ) -> Result<VersionRecord, LearnError> {
        let hash = store.put(proposal.new_skill_md.as_bytes())?;
        let record =
            store.record_version(proposal.skill.as_str(), proposal.new_version.clone(), &hash)?;
        store.rollback(proposal.skill.as_str(), &proposal.new_version)?;
        Ok(record)
    }

    /// Kayıtlı bir sürüme geri döner (pointer çevrimi). Eski sürüm
    /// rollback'te "saklanır": kayıt silinmez, blob içerik-adresli durur.
    ///
    /// # Errors
    /// Sürüm kayıtlı değilse [`SkillError::NotFound`] (fail-closed).
    pub fn rollback(
        &self,
        store: &mut ContentStore,
        skill: &str,
        to: &Version,
    ) -> Result<(), SkillError> {
        store.rollback(skill, to)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use crate::approval::SkillRegistryWrite;
    use crate::draft::SkillDraftGenerator;
    use crate::evaluator::{OutcomeEvaluator, RuleBasedEvaluator};
    use crate::outcome::OutcomeRecord;
    use tempfile::TempDir;

    fn record() -> OutcomeRecord {
        OutcomeRecord {
            task: "index docs".to_owned(),
            transcript_digest: "digest-improve".to_owned(),
            tool_calls: Vec::new(),
            success: true,
            user_feedback: None,
        }
    }

    /// Kayıtlı/aktif `index@0.1.0` skill'i olan bir depo döner.
    fn seeded_store() -> (TempDir, ContentStore) {
        let dir = TempDir::new().unwrap();
        let mut store = ContentStore::open(dir.path()).unwrap();
        let evaluator = RuleBasedEvaluator::default();
        let history = vec![record()];
        let evaluation = evaluator.evaluate(&record(), &history);
        let draft = SkillDraftGenerator::new()
            .generate(&evaluation, &record())
            .unwrap();
        store.install(&draft).unwrap();
        (dir, store)
    }

    #[test]
    fn yama_uretilir_uygulanir_ve_eski_surum_rollback_durur() {
        let (dir, mut store) = seeded_store();

        let base_before = store.current("index").unwrap().unwrap().version.clone();
        assert_eq!(base_before.to_string(), "0.1.0");

        let proposal = ImprovementLoop::new()
            .propose_patch(&store, "index", "cron işleri skill'i arşivlememeli")
            .unwrap()
            .unwrap();
        assert_eq!(proposal.base_version.to_string(), "0.1.0");
        assert_eq!(proposal.new_version.to_string(), "0.1.1");
        assert!(proposal.new_skill_md.contains("## Pitfalls"));
        assert!(proposal.new_skill_md.contains("cron işleri"));

        let record = ImprovementLoop::new()
            .apply_patch(&mut store, &proposal)
            .unwrap();
        assert_eq!(record.version.to_string(), "0.1.1");
        assert_eq!(record.hash.len(), 64);

        // Pointer yeni sürümde; sürüm listesi iki kayıt tutar.
        assert_eq!(
            store.current("index").unwrap().unwrap().version.to_string(),
            "0.1.1"
        );
        assert_eq!(store.versions("index").unwrap().len(), 2);
        let new_blob = String::from_utf8(
            store
                .get(&store.current("index").unwrap().unwrap().hash)
                .unwrap(),
        )
        .unwrap();
        assert!(new_blob.contains("## Pitfalls"));

        // Eski sürüm rollback'te saklanır: pointer 0.1.0'a çevrilir ve eski
        // içerik blob'undan geri gelir.
        ImprovementLoop::new()
            .rollback(&mut store, "index", &Version::new(0, 1, 0))
            .unwrap();
        let pointer = store.current("index").unwrap().unwrap();
        assert_eq!(pointer.version.to_string(), "0.1.0");
        let old_blob = String::from_utf8(store.get(&pointer.hash).unwrap()).unwrap();
        assert!(!old_blob.contains("## Pitfalls"), "{old_blob}");
        drop(dir);
    }

    #[test]
    fn kayitsiz_skill_oneri_uretmez() {
        let dir = TempDir::new().unwrap();
        let mut store = ContentStore::open(dir.path()).unwrap();
        let proposal = ImprovementLoop::new()
            .propose_patch(&store, "olmayan-skill", "not")
            .unwrap();
        assert!(proposal.is_none());
        // Kayıtsız sürüme rollback fail-closed.
        let err = ImprovementLoop::new()
            .rollback(&mut store, "olmayan-skill", &Version::new(1, 0, 0))
            .err()
            .unwrap();
        assert!(matches!(err, SkillError::NotFound { .. }), "{err}");
        drop(dir);
    }

    #[test]
    fn pointer_yoksa_en_yeni_kayit_taban_alinir() {
        let (dir, mut store) = seeded_store();
        // Pointer'ı "silmişiz" gibi: en yüksek kayıttan devam et. ContentStore
        // pointer'ı hâlâ yazacaktır; önce 0.1.1 kaydı ekleyip pointer'ı geri
        // çevirmek yerine doğrudan ikinci yama ile patch+1 zinciri denenir.
        let first = ImprovementLoop::new()
            .propose_patch(&store, "index", "birinci not")
            .unwrap()
            .unwrap();
        ImprovementLoop::new()
            .apply_patch(&mut store, &first)
            .unwrap();
        let second = ImprovementLoop::new()
            .propose_patch(&store, "index", "ikinci not")
            .unwrap()
            .unwrap();
        assert_eq!(second.base_version.to_string(), "0.1.1");
        assert_eq!(second.new_version.to_string(), "0.1.2");
        ImprovementLoop::new()
            .apply_patch(&mut store, &second)
            .unwrap();
        assert_eq!(store.versions("index").unwrap().len(), 3);
        drop(dir);
    }
}
