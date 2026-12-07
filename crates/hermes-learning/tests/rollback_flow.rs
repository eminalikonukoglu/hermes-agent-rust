//! Rollback/restore tam akış entegrasyon testleri (docs/08-skills-learning.md
//! §4.5 "fail-closed: blob eksik → kısmi geri alma yok" + §7.3/§7.4 denetim
//! zinciri). Gerçek `ContentStore` üzerinde çalışır; offline'dır.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use hermes_learning::evaluator::{OutcomeEvaluator, RuleBasedEvaluator};
use hermes_learning::outcome::OutcomeRecord;
use hermes_learning::{
    ApprovalMode, HeuristicReviewer, LifecycleAction, LifecyclePolicy, PromotionOutcome,
    ReviewDecision, ReviewFork, ReviewInput, SkillDraftGenerator, SkillLifecycle,
};
use hermes_skills::{ContentStore, SkillName};
use semver::Version;
use tempfile::TempDir;

/// Promosyon hedefi snapshot'ı: agent_created, korumasız, aktif.
fn target(skill: &str) -> hermes_learning::SkillSnapshot {
    hermes_learning::SkillSnapshot {
        name: SkillName::new(skill).unwrap(),
        origin: hermes_learning::SkillOrigin::AgentCreated,
        pinned: false,
        locked: false,
        cron_referenced: false,
        state: hermes_learning::LifecycleState::Active,
        deprecated: false,
        tags: Vec::new(),
        category: None,
        idle_days: 0,
    }
}

fn record() -> OutcomeRecord {
    OutcomeRecord {
        task: "extract invoice totals".to_owned(),
        transcript_digest: "digest-entegrasyon".to_owned(),
        tool_calls: Vec::new(),
        success: true,
        user_feedback: None,
    }
}

fn draft() -> hermes_learning::SkillDraft {
    let evaluator = RuleBasedEvaluator::default();
    let history = vec![record()];
    let evaluation = evaluator.evaluate(&record(), &history);
    SkillDraftGenerator::new()
        .generate(&evaluation, &record())
        .unwrap()
}

/// Otomatik onay modlu lifecycle + depo.
fn setup() -> (TempDir, SkillLifecycle<ContentStore>) {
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

fn blob_path(store: &ContentStore, hash: &str) -> std::path::PathBuf {
    store.root().join("blobs").join("sha256").join(hash)
}

fn pointer_version(lifecycle: &SkillLifecycle<ContentStore>, skill: &str) -> String {
    lifecycle
        .registry()
        .current(skill)
        .unwrap()
        .unwrap()
        .version
        .to_string()
}

fn pointer_content(lifecycle: &SkillLifecycle<ContentStore>, skill: &str) -> String {
    let hash = lifecycle.registry().current(skill).unwrap().unwrap().hash;
    String::from_utf8(lifecycle.registry().get(&hash).unwrap()).unwrap()
}

#[test]
fn tam_akis_kur_yama_geri_al_yeniden_yukle() {
    let (dir, mut lifecycle) = setup();

    // 1. v0.1.0 kur.
    let skill_md_v1 = draft().to_skill_md();
    lifecycle.submit_draft(draft()).unwrap();
    assert_eq!(pointer_version(&lifecycle, "extract"), "0.1.0");
    assert_eq!(pointer_content(&lifecycle, "extract"), skill_md_v1);

    // 2. Yama: v0.1.1.
    let skill_md_v2 =
        format!("{skill_md_v1}\n## Pitfalls\n\n- cron işleri skill'i arşivlememeli\n");
    let outcome = lifecycle
        .promote(
            "extract",
            "pitfall notu",
            &skill_md_v1,
            skill_md_v2.clone(),
            &target("extract"),
            true,
        )
        .unwrap();
    assert!(matches!(outcome, PromotionOutcome::Applied(_)));
    assert_eq!(pointer_version(&lifecycle, "extract"), "0.1.1");
    assert_eq!(pointer_content(&lifecycle, "extract"), skill_md_v2);
    assert_eq!(
        lifecycle.registry().versions("extract").unwrap().len(),
        2,
        "eski sürüm kaydı silinmez (dosya üstüne yazma yok)"
    );

    // 3. Rollback → v0.1.0 içeriği blob'dan geri gelir.
    lifecycle
        .rollback("extract", &Version::new(0, 1, 0))
        .unwrap();
    assert_eq!(pointer_version(&lifecycle, "extract"), "0.1.0");
    assert_eq!(pointer_content(&lifecycle, "extract"), skill_md_v1);

    // 4. Restore → v0.1.1 yeniden aktif.
    lifecycle
        .restore("extract", &Version::new(0, 1, 1))
        .unwrap();
    assert_eq!(pointer_version(&lifecycle, "extract"), "0.1.1");

    // 5. Denetim izi: her mutasyon bir girdi; JSONL dökümü tutarlı.
    let actions: Vec<&LifecycleAction> = lifecycle
        .audit()
        .iter()
        .map(|event| &event.action)
        .collect();
    assert!(actions.contains(&&LifecycleAction::DraftApproved));
    assert!(actions.contains(&&LifecycleAction::Promoted));
    assert!(actions.contains(&&LifecycleAction::RolledBack));
    assert!(actions.contains(&&LifecycleAction::Restored));
    let jsonl = lifecycle.audit_jsonl();
    assert_eq!(jsonl.lines().count(), lifecycle.audit().len());
    drop(lifecycle);
    drop(dir);
}

#[test]
fn blob_eksik_fail_closed_kismi_geri_alma_yok() {
    let (dir, mut lifecycle) = setup();
    let base = draft().to_skill_md();
    lifecycle.submit_draft(draft()).unwrap(); // v0.1.0
    lifecycle
        .promote(
            "extract",
            "not",
            &base,
            format!("{base}\n## Pitfalls\n\n- not\n"),
            &target("extract"),
            true,
        )
        .unwrap(); // v0.1.1

    // v0.1.0'ın blob'unu fiziksel sil (bozuk depo/taşınma senaryosu).
    let v010_hash = lifecycle
        .registry()
        .versions("extract")
        .unwrap()
        .iter()
        .find(|record| record.version == Version::new(0, 1, 0))
        .unwrap()
        .hash
        .clone();
    std::fs::remove_file(blob_path(lifecycle.registry(), &v010_hash)).unwrap();

    // v0.1.0'a rollback: blob eksik → hata; pointer DEĞİŞMEZ (kısmi geri
    // alma yok — fail-closed).
    let err = lifecycle
        .rollback("extract", &Version::new(0, 1, 0))
        .err()
        .unwrap_or_else(|| panic!("NotFound bekleniyordu"));
    assert!(
        err.to_string().contains("bulunamadı") || err.to_string().contains("kayıtlı değil"),
        "{err}"
    );
    assert_eq!(
        pointer_version(&lifecycle, "extract"),
        "0.1.1",
        "pointer korunmalı"
    );
    assert_eq!(
        pointer_content(&lifecycle, "extract"),
        format!("{base}\n## Pitfalls\n\n- not\n")
    );
    // Denetim izinde rollback girdisi YOK (mutasyon gerçekleşmedi).
    assert!(
        !lifecycle
            .audit()
            .iter()
            .any(|event| event.action == LifecycleAction::RolledBack)
    );

    // Blob onarılır → rollback artık çalışır (depoya dokunmadan).
    std::fs::write(blob_path(lifecycle.registry(), &v010_hash), base.as_bytes()).unwrap();
    lifecycle
        .rollback("extract", &Version::new(0, 1, 0))
        .unwrap();
    assert_eq!(pointer_version(&lifecycle, "extract"), "0.1.0");
    drop(lifecycle);
    drop(dir);
}

#[test]
fn onay_red_ve_geri_alma_denetim_zinciri() {
    let dir = TempDir::new().unwrap();
    let store = ContentStore::open(dir.path()).unwrap();
    // Kuyruk modu: iki taslak sun, birini onayla birini reddet, sonra geri al.
    let mut lifecycle = SkillLifecycle::builder(store)
        .policy(LifecyclePolicy {
            approval_mode: ApprovalMode::Queue,
            ..LifecyclePolicy::default()
        })
        .build();

    let first = draft();
    let first_id = first.draft_id.clone();
    let second = draft(); // aynı tip → aynı draft_id (deterministik türetim)
    let same_id = second.draft_id == first_id;
    lifecycle.submit_draft(first).unwrap();
    if !same_id {
        let second_id = second.draft_id.clone();
        lifecycle.submit_draft(second).unwrap();
        assert_eq!(lifecycle.pending().len(), 2);
        assert!(lifecycle.deny(&second_id, "kapsam dışı"));
    } else {
        // Aynı türetim: tek taslak kuyrukta.
        assert_eq!(lifecycle.pending().len(), 1);
    }

    let installed = lifecycle.approve(&first_id).unwrap().unwrap();
    assert_eq!(installed.version.to_string(), "0.1.0");

    // Onaylı sürümü geri al: kayıt yoksa fail-closed (NotFound).
    let err = lifecycle
        .rollback("extract", &Version::new(9, 9, 9))
        .err()
        .unwrap_or_else(|| panic!("NotFound bekleniyordu"));
    assert!(err.to_string().contains("kayıtlı değil"), "{err}");

    // Review fork veto/passes kaydı bağımsız çalışır.
    let mut forks = ReviewFork::new();
    let record = forks
        .run(&ReviewInput::for_draft(draft()), &HeuristicReviewer)
        .unwrap();
    assert_eq!(record.decision, ReviewDecision::Pass);
    drop(lifecycle);
    drop(dir);
}

#[test]
fn curatorden_arsiv_sonrasi_restore_tam_akis() {
    // Curator arşiv kararı (durum deposu) + lifecycle restore (pointer)
    // birlikte: silme yok, arşivden dönüş mümkün.
    let dir = TempDir::new().unwrap();
    let store = ContentStore::open(dir.path()).unwrap();
    let mut lifecycle = SkillLifecycle::builder(store)
        .policy(LifecyclePolicy {
            approval_mode: ApprovalMode::Auto,
            ..LifecyclePolicy::default()
        })
        .build();
    lifecycle.submit_draft(draft()).unwrap();
    let skill = SkillName::new("extract").unwrap();

    let mut state = hermes_learning::MemoryCuratorState::default();
    hermes_learning::CuratorStateStore::set_state(
        &mut state,
        &skill,
        hermes_learning::LifecycleState::Archived,
    )
    .unwrap();

    // Arşivde olsa bile sürüm depositindeki kayıt restore edilebilir.
    lifecycle
        .restore("extract", &Version::new(0, 1, 0))
        .unwrap();
    assert_eq!(pointer_version(&lifecycle, "extract"), "0.1.0");
    hermes_learning::CuratorStateStore::set_state(
        &mut state,
        &skill,
        hermes_learning::LifecycleState::Active,
    )
    .unwrap();
    assert_eq!(
        state.states.get("extract"),
        Some(&hermes_learning::LifecycleState::Active)
    );
    drop(lifecycle);
    drop(dir);
}
